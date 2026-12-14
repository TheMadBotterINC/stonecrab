# SPDX-License-Identifier: Apache-2.0
# Build from the repository root with the same image index as interop/pymodbus.
# docker build -f interop/asyncua/Dockerfile -t stonecrab-interop-asyncua:local .
FROM python:3.12-slim@sha256:12316debbfb86890f6b2d825820612741ba527ad5a44e3902759141d572bfe8f

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    PIP_ROOT_USER_ACTION=ignore \
    COVERAGE_FILE=/tmp/.coverage \
    OPCUA_PKI_DIR=/pki \
    OPCUA_ADVERTISED_HOST=127.0.0.1 \
    OPCUA_PORT=4845

WORKDIR /app
COPY interop/asyncua/requirements.txt .
RUN python -m pip install --no-cache-dir --only-binary=:all: --require-hashes -r requirements.txt \
    && python -m pip check

# Load the immutable standard namespace once, before any peer data or
# credentials exist. Each test still creates its own server and S81 nodes.
RUN python -c 'import asyncio, pathlib, asyncua; asyncio.run(asyncua.Server().init(pathlib.Path("/opt/stonecrab-asyncua")))'

# Use the base image's OpenSSL CLI and the same disposable certificates as open62541.
COPY interop/open62541/pki.sh /usr/local/bin/
RUN openssl version && install -d -m 0700 -o 10001 -g 10001 /pki
COPY interop/asyncua/server.py interop/asyncua/nodes.py \
     interop/asyncua/test_server.py interop/asyncua/test_nodes.py ./

USER 10001:10001
EXPOSE 4845
# Generate keys at startup, including for test commands. Forward signals to the server.
ENTRYPOINT ["/bin/sh", "-ec", "/usr/local/bin/pki.sh && exec \"$@\"", "--"]
CMD ["python", "server.py"]
