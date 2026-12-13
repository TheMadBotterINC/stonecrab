# SPDX-License-Identifier: Apache-2.0
# Same multi-architecture image digest as the pymodbus interop peer.
FROM python:3.12-slim@sha256:12316debbfb86890f6b2d825820612741ba527ad5a44e3902759141d572bfe8f
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 PIP_DISABLE_PIP_VERSION_CHECK=1
WORKDIR /factory
COPY requirements.txt .
# Resolve only the listed wheels. Missing transitive pins must fail the build.
RUN python -m pip install --no-cache-dir --only-binary=:all: --no-deps -r requirements.txt \
    && python -m pip check
# Cache asyncua's generated 250k-line namespace once. Tracing its construction
# under CPython 3.12 would dominate the first-party branch coverage run.
RUN python -c 'import asyncio, pathlib, asyncua; asyncio.run(asyncua.Server().init(pathlib.Path("/opt/stonecrab-ua")))'
COPY plant.py server.py test_plant.py test_server.py test.sh .
USER 10001
CMD ["python", "server.py", "--container"]
