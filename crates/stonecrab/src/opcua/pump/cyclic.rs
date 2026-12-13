//! One reporting schedule per cyclic request. Only changes go over the wire.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-OP-SUBSCRIBE-CYCLIC
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-CYCLIC-EMIT
//! # Compatibility: docs/parity/opcua.md#OPCUA-DIV-NO-BACKGROUND-TASKS

use std::collections::BTreeMap;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use super::{Reporting, Ticket};
use crate::opcua::codec::DataValue;
use crate::opcua::{OpcuaDataType, read, value};
use crate::{
    Deadline, ErrorKind, OpFuture, Operation, PlcError, Result, SubscriptionSender, TagId,
};

/// Only accepted handles with at least one notification occupy a slot. Handle
/// order matches request order, including holes left by per-item refusals.
#[derive(Default)]
pub(super) struct Latest(BTreeMap<u32, Arc<Sample>>);

struct Sample {
    tag: TagId,
    data: DataValue,
    sampled: Instant,
    target: OpcuaDataType,
}

impl Latest {
    pub(super) fn update(
        &mut self,
        handle: u32,
        tag: TagId,
        data: DataValue,
        sampled: Instant,
        target: OpcuaDataType,
    ) {
        self.0.insert(
            handle,
            Arc::new(Sample {
                tag,
                data,
                sampled,
                target,
            }),
        );
    }
}

/// This state stays with the receiver, so other callers advancing the shared
/// Publish can update samples without starting timers for idle consumers.
pub(super) struct Schedule {
    interval: Duration,
    due: Instant,
    timer: Option<OpFuture<'static, ()>>,
    batch: Option<OpFuture<'static, ()>>,
}

impl Schedule {
    pub(super) fn new(interval: Duration, now: Instant) -> Result<Self> {
        Ok(Self {
            interval,
            due: Deadline::after(now, interval)?.instant(),
            timer: None,
            batch: None,
        })
    }

    pub(super) fn pause(&mut self) {
        self.timer = None;
    }

    pub(super) fn poll(&mut self, ticket: &Ticket, cx: &mut Context<'_>) -> Result<()> {
        let batch = if let Some(batch) = &mut self.batch {
            batch
        } else {
            let clock = &ticket.session.clock;
            if clock.now() < self.due {
                let timer = self.timer.get_or_insert_with(|| {
                    let clock = Arc::clone(clock);
                    let due = self.due;
                    Box::pin(async move { clock.sleep_until(due).await })
                });
                let Poll::Ready(result) = timer.as_mut().poll(cx) else {
                    return Ok(());
                };
                result?;
            }
            self.timer = None;
            let now = clock.now();
            if now < self.due {
                return Err(PlcError::new(
                    ErrorKind::InvalidConfig,
                    "cyclic timer woke early",
                ));
            }
            let Some((sender, samples)) = snapshot(ticket) else {
                // A concurrent Publish can own the stream briefly. Its return
                // to the registry wakes this receiver.
                return Ok(());
            };
            let (missed, past) = crate::clock::ticks(self.due, now, self.interval);
            self.due = Deadline::after(now, self.interval.saturating_sub(past))?.instant();
            if samples.is_empty() {
                // Arm the next tick on the next poll, with no synthetic value.
                cx.waker().wake_by_ref();
                return Ok(());
            }
            sender.count_skipped(missed);
            self.batch.insert(Box::pin(emit(sender, samples)))
        };
        if let Poll::Ready(result) = batch.as_mut().poll(cx) {
            self.batch = None;
            result?;
        }
        Ok(())
    }
}

// Hold the registry only to snapshot references. Cloning payloads, decoding
// values and waiting for queue space all happen outside the lock.
fn snapshot(ticket: &Ticket) -> Option<(Arc<SubscriptionSender>, Vec<Arc<Sample>>)> {
    let registry = ticket.session.pump.lock();
    let route = registry.routes.get(&ticket.id)?;
    let Reporting::Cyclic(latest) = &route.stream.as_ref()?.reporting else {
        return None;
    };
    let samples = latest.0.values().map(Arc::clone).collect();
    let sender = Arc::clone(&route.sender);
    drop(registry);
    Some((sender, samples))
}

async fn emit(sender: Arc<SubscriptionSender>, samples: Vec<Arc<Sample>>) -> Result<()> {
    let mut budget = value::MAX_VALUE_NODES;
    for sample in samples {
        // Receipt time, quality, and device timestamps belong to the sample.
        sender
            .send(read::item(
                Operation::Subscribe,
                sample.tag.clone(),
                sample.data.clone(),
                sample.sampled,
                sample.target,
                &mut budget,
            ))
            .await?;
    }
    Ok(())
}
