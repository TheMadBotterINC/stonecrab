//! Caller-driven network work. The Session owns one Publish, independent of
//! which receiver polled it. Foreground operations can advance outstanding work.

use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};

use super::{Hub, Service, Session, Stream, SubscriptionAcknowledgement, malformed, service};
use crate::OpFuture;
use crate::opcua::lane::Lane;
use crate::{CancellationToken, Clock, Deadline, ErrorKind, PlcError, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TOO_MANY_PUBLISH_REQUESTS: u32 = 0x8078_0000;
const INVALID_SUBSCRIPTION: u32 = 0x8028_0000;

type Delivery = Pin<Box<dyn Future<Output = (Stream, Result<()>)> + Send>>;

#[derive(Default)]
pub(super) struct Engine {
    publish: Option<OpFuture<'static, Service>>,
    acknowledgements: Vec<u32>,
    // A reply may already be in transit when DeleteSubscriptions completes.
    // Retain only the ids from this single flight, never an unbounded history.
    in_flight: BTreeSet<u32>,
    deleting: Option<(u32, OpFuture<'static, ()>)>,
    delivering: BTreeMap<u32, Delivery>,
    deferred: Option<(Service, Instant)>,
}

impl Session {
    /// A suspended receive can own the wire. Poll it after a foreground request
    /// asks the lane for access, even if the original receiver went away.
    pub(in crate::opcua) async fn assist<T>(
        &self,
        operation: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut operation = pin!(operation);
        let mut listener = self.pump.listen();
        poll_fn(|cx| {
            let result = operation.as_mut().poll(cx);
            if result.is_pending() {
                listener.register(cx.waker());
                self.step(false, cx);
            }
            if self.lane.is_failed() {
                self.pump.terminate(Some(ErrorKind::Disconnected));
            }
            result
        })
        .await
    }

    pub(in crate::opcua) async fn flush_deletes(
        &self,
        deadline: Deadline,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if self.pump.lock().deleting.is_empty() {
            return Ok(());
        }
        let mut listener = self.pump.listen();
        let flush = poll_fn(|cx| {
            listener.register(cx.waker());
            self.step(false, cx);
            if let Some(kind) = self.lane.failure_kind() {
                return Poll::Ready(Err(PlcError::new(kind, "subscription cleanup failed")));
            }
            if self.pump.lock().deleting.is_empty() {
                return Poll::Ready(Ok(()));
            }
            Poll::Pending
        });
        crate::opcua::channel::within(self.clock.as_ref(), deadline, cancel, flush).await
    }

    pub(super) fn step(&self, receive: bool, cx: &Context<'_>) {
        let Ok(mut engine) = self.pump.engine.try_lock() else {
            // A simultaneous poll is short and never holds the lock across an await.
            cx.waker().wake_by_ref();
            return;
        };
        let waker = Waker::from(Arc::clone(&self.pump.signal));
        let mut context = Context::from_waker(&waker);
        let result = engine.advance(self, receive, &mut context);
        if let Err(error) = result {
            let kind = error.kind();
            *engine = Engine::default();
            drop(engine);
            self.pump.terminate(Some(kind));
            // No other caller can safely reuse an uncorrelated Session.
            self.lane.fail(error);
            if let Some(owner) = self.pump.owner.upgrade() {
                owner.observe_failure();
            }
        }
    }

    pub(in crate::opcua) fn end_subscriptions(&self, reason: Option<ErrorKind>) {
        self.pump.terminate(reason);
        if let Ok(mut engine) = self.pump.engine.try_lock() {
            *engine = Engine::default();
        }
    }
}

impl Engine {
    fn advance(&mut self, session: &Session, receive: bool, cx: &mut Context<'_>) -> Result<()> {
        let hub = &session.pump;
        let idle = {
            let registry = hub.lock();
            registry.closed || registry.routes.is_empty() && registry.deleting.is_empty()
        };
        if idle {
            return Ok(());
        }
        if session.lane.is_failed() || session.lane.expired(session.revised_timeout) {
            return Err(PlcError::new(
                ErrorKind::Disconnected,
                "subscription Session expired",
            ));
        }

        // Never leave an unpolled Delete holding the only transport lease.
        if self.deleting.is_none()
            && let Some(&id) = hub.lock().deleting.first()
        {
            let deadline = Deadline::after(session.clock.now(), session.request_timeout)?;
            let lane = Arc::clone(&session.lane);
            let token = session.authentication_token.clone();
            self.deleting = Some((
                id,
                Box::pin(async move {
                    let cancel = CancellationToken::new();
                    lane.wait_capacity(0, deadline, &cancel).await?;
                    let result = lane
                        .exchange_until(
                            &token,
                            847,
                            |request_header| Service::DeleteSubscriptionsRequest {
                                request_header,
                                subscription_ids: Some(vec![id]),
                            },
                            deadline,
                            &cancel,
                        )
                        .await;
                    deleted(result)
                }),
            ));
        }
        if let Some((id, delete)) = &mut self.deleting
            && let Poll::Ready(result) = delete.as_mut().poll(cx)
        {
            result?;
            hub.lock().deleting.remove(id);
            self.deleting = None;
            hub.signal.notify();
        }
        self.drain(hub, cx);
        if hub.lock().routes.is_empty() && self.deleting.is_none() {
            self.publish = None;
            self.acknowledgements.clear();
            self.in_flight.clear();
            self.deferred = None;
            return Ok(());
        }
        if let Some((reply, sampled)) = self.deferred.take() {
            self.route(hub, reply, sampled)?;
            self.drain(hub, cx);
            return Ok(());
        }

        if receive && self.publish.is_none() && self.deleting.is_none() {
            self.start(session)?;
        }
        let Some(publish) = &mut self.publish else {
            return Ok(());
        };
        if let Poll::Ready(reply) = publish.as_mut().poll(cx) {
            self.publish = None;
            let checked = reply.and_then(|mut reply| {
                self.check_results(hub, &mut reply)?;
                Ok(reply)
            });
            match checked {
                Ok(reply) => self.route(hub, reply, session.clock.now())?,
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::DeviceException | ErrorKind::Backpressure
                    ) =>
                {
                    // A service fault has no subscription id. End the affected
                    // streams without failing unrelated reads on a healthy lane.
                    let kind = if service::service_status(&error)
                        .is_some_and(|s| s.0 == TOO_MANY_PUBLISH_REQUESTS)
                    {
                        ErrorKind::Backpressure
                    } else {
                        error.kind()
                    };
                    self.acknowledgements.clear();
                    for id in std::mem::take(&mut self.in_flight) {
                        hub.remove(id, Some(kind));
                    }
                }
                Err(error) => return Err(error),
            }
            self.drain(hub, cx);
            // One response per poll. Wake every waiter, including on keep-alives.
            hub.signal.notify();
        }
        Ok(())
    }

    fn start(&mut self, session: &Session) -> Result<()> {
        let mut acks = Vec::new();
        let mut period = Duration::MAX;
        self.in_flight.clear();
        for (&id, route) in &mut session.pump.lock().routes {
            self.in_flight.insert(id);
            period = period.min(route.interval);
            if let Some(sequence_number) = route.stream.as_mut().and_then(|s| s.acknowledge.take())
            {
                self.acknowledgements.push(id);
                acks.push(SubscriptionAcknowledgement {
                    subscription_id: id,
                    sequence_number,
                });
            }
        }
        // The final receiver can be dropped between the idle check and
        // acquiring the registry lock above. There is no timeout to compute.
        if self.in_flight.is_empty() {
            return Ok(());
        }
        let clock = Arc::clone(&session.clock);
        let lane = Arc::clone(&session.lane);
        let token = session.authentication_token.clone();
        let deadline = Deadline::after(clock.now(), period.saturating_mul(10))?;
        self.publish = Some(Box::pin(async move {
            let cancel = CancellationToken::new();
            lane.wait_capacity(1, deadline, &cancel).await?;
            let exchange = lane.exchange_until(
                &token,
                826,
                |request_header| Service::PublishRequest {
                    request_header,
                    subscription_acknowledgements: (!acks.is_empty()).then_some(acks),
                },
                deadline,
                &cancel,
            );
            with_renewal(&lane, clock.as_ref(), deadline, &cancel, exchange).await
        }));
        Ok(())
    }

    // Results correspond to the previous request's ACK array. They are unrelated
    // to the id of the subscription whose data arrived in this response.
    fn check_results(&mut self, hub: &Hub, reply: &mut Service) -> Result<()> {
        let Service::PublishResponse {
            response_header,
            results,
            ..
        } = reply
        else {
            return Err(malformed("expected PublishResponse"));
        };
        if response_header.service_result.0 & 0xc000_0000 != 0 {
            return Err(service::status_error(response_header.service_result));
        }
        let results = results.take().unwrap_or_default();
        if results.len() != self.acknowledgements.len() {
            return Err(malformed("invalid acknowledgement count"));
        }
        for (id, status) in self.acknowledgements.drain(..).zip(results) {
            if status.0 & 0xc000_0000 != 0 {
                hub.remove(id, Some(ErrorKind::DeviceException));
            }
        }
        Ok(())
    }

    fn route(&mut self, hub: &Hub, reply: Service, sampled: Instant) -> Result<()> {
        let Service::PublishResponse {
            subscription_id: id,
            ..
        } = reply
        else {
            return Err(malformed("expected PublishResponse"));
        };
        let mut registry = hub.lock();
        if registry.creating.contains(&id) || self.delivering.contains_key(&id) {
            // A new subscription can be created after this Publish was sent,
            // then deleted while this one extra wire reply is deferred.
            self.in_flight.insert(id);
            self.deferred = Some((reply, sampled));
            return Ok(());
        }
        let Some(route) = registry.routes.get_mut(&id) else {
            // A response can race a local stop and server deletion.
            if registry.deleting.contains(&id) || self.in_flight.contains(&id) {
                return Ok(());
            }
            return Err(malformed("foreign subscription id"));
        };
        let Some(mut stream) = route.stream.take() else {
            return Err(malformed("missing subscription state"));
        };
        let sender = Arc::clone(&route.sender);
        drop(registry);
        self.delivering.insert(
            id,
            Box::pin(async move {
                let result = stream.deliver(reply, false, sampled, &sender).await;
                (stream, result)
            }),
        );
        Ok(())
    }

    fn drain(&mut self, hub: &Hub, cx: &mut Context<'_>) {
        self.delivering.retain(|id, delivery| {
            let Poll::Ready((stream, result)) = delivery.as_mut().poll(cx) else {
                return true;
            };
            if let Err(error) = result {
                hub.remove(*id, Some(error.kind()));
            } else if let Some(route) = hub.lock().routes.get_mut(id) {
                route.stream = Some(stream);
            }
            hub.signal.notify();
            false
        });
    }
}

fn deleted(result: Result<Service>) -> Result<()> {
    if result.as_ref().is_err_and(|error| {
        service::service_status(error).is_some_and(|status| status.0 == INVALID_SUBSCRIPTION)
    }) {
        return Ok(());
    }
    let Service::DeleteSubscriptionsResponse {
        response_header,
        results,
        ..
    } = result?
    else {
        return Err(malformed("expected DeleteSubscriptionsResponse"));
    };
    let status = if response_header.service_result.0 & 0xc000_0000 != 0 {
        response_header.service_result
    } else {
        let [status] = results.as_deref().unwrap_or_default() else {
            return Err(malformed("invalid deletion result count"));
        };
        *status
    };
    if status.0 & 0xc000_0000 == 0 || status.0 == INVALID_SUBSCRIPTION {
        Ok(())
    } else {
        Err(service::status_error(status))
    }
}

// A long Publish must not starve token renewal. Poll both futures while renewing:
// the lane can need the pending receiver to release the transport for OPN.
async fn with_renewal(
    lane: &Lane,
    clock: &dyn Clock,
    deadline: Deadline,
    cancel: &CancellationToken,
    mut publish: OpFuture<'_, Service>,
) -> Result<Service> {
    loop {
        let Some(due) = lane
            .next_renewal()
            .filter(|instant| *instant < deadline.instant())
        else {
            return publish.await;
        };
        let mut timer = clock.sleep_until(due);
        let outcome = poll_fn(|cx| {
            if let Poll::Ready(result) = publish.as_mut().poll(cx) {
                return Poll::Ready(Some(result));
            }
            timer.as_mut().poll(cx).map(|result| result.err().map(Err))
        })
        .await;
        if let Some(result) = outcome {
            return result;
        }
        let mut renewal = pin!(lane.prepare(deadline, cancel));
        let mut received = None;
        poll_fn(|cx| {
            if received.is_none()
                && let Poll::Ready(result) = publish.as_mut().poll(cx)
            {
                received = Some(result);
            }
            renewal.as_mut().poll(cx)
        })
        .await?;
        if let Some(result) = received {
            return result;
        }
    }
}

#[cfg(test)]
#[cfg(feature = "testkit")]
mod tests;
