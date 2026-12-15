# asyncua peer dependencies

This is the S122 verification for [decision E20](../../docs/POST_ALPHA_PLAN.md).
The peer runs in its own disposable process. The Rust crate communicates with
it over OPC UA. No third-party Python code or wheels are committed or included
in the crate.

## Image and install

The [Dockerfile](Dockerfile) uses the Docker Official Image for
[Python](https://hub.docker.com/_/python), the same multi-architecture index
recorded on 2026-10-27 in the [pymodbus recipe](../pymodbus/Dockerfile).

```text
python:3.12-slim@sha256:12316debbfb86890f6b2d825820612741ba527ad5a44e3902759141d572bfe8f
```

The build uses the base image's OpenSSL command for the shared
[PKI script](../open62541/pki.sh) and prints its version. UID 10001 runs that
script at container startup to generate fresh credentials in `/pki`. The
[build context](Dockerfile.dockerignore) admits only that script, the Python
server, the node definitions, their tests and [requirements.txt](requirements.txt).

The lock covers CPython 3.12 on Linux amd64 and arm64. Pip resolves all
dependencies with `--only-binary=:all: --require-hashes`, then runs `pip check`.
There are 12 runtime distributions and one test tool. The three platform-specific
distributions are cffi, cryptography and coverage. Each has two hashes in the
lock, arm64 first. The other ten wheels are architecture-independent.

## Wheel metadata

On 2026-12-13 we downloaded both sets of wheels, compared every SHA-256
with its PyPI release record and inspected each wheel's `.dist-info/METADATA`
and license files. The links below point to the corresponding version's
release files. The field column gives the source in the package metadata.

| Distribution | Required by | Field | License |
| --- | --- | --- | --- |
| [asyncua 2.1.0](https://pypi.org/project/asyncua/2.1.0/#files) | Peer | License | GNU Lesser General Public License v3 or later (`LGPL-3.0-or-later`) |
| [aiosqlite 0.22.1](https://pypi.org/project/aiosqlite/0.22.1/#files) | asyncua | Classifier | `License :: OSI Approved :: MIT License` |
| [anyio 4.16.0](https://pypi.org/project/anyio/4.16.0/#files) | asyncua | License-Expression | `MIT` |
| [cryptography 51.0.1](https://pypi.org/project/cryptography/51.0.1/#files) | asyncua | License-Expression | `Apache-2.0 OR BSD-3-Clause` |
| [cffi 2.1.1](https://pypi.org/project/cffi/2.1.1/#files) | cryptography | License-Expression | `MIT-0` |
| [pycparser 3.12](https://pypi.org/project/pycparser/3.12/#files) | cffi | License-Expression | `BSD-3-Clause` |
| [idna 3.22](https://pypi.org/project/idna/3.22/#files) | anyio | License-Expression | `BSD-3-Clause` |
| [python-dateutil 4.0.0](https://pypi.org/project/python-dateutil/4.0.0/#files) | asyncua | License-Expression | `BSD-3-Clause` |
| [tzdata 2026.6](https://pypi.org/project/tzdata/2026.6/#files) | python-dateutil | License | `Apache-2.0` |
| [pytz 2026.6](https://pypi.org/project/pytz/2026.6/#files) | asyncua | License | `MIT` |
| [sortedcontainers 2.4.0](https://pypi.org/project/sortedcontainers/2.4.0/#files) | asyncua | License | Apache 2.0 |
| [typing-extensions 4.16.0](https://pypi.org/project/typing-extensions/4.16.0/#files) | asyncua and anyio | License-Expression | `PSF-2.0` |
| [coverage 7.18.0](https://pypi.org/project/coverage/7.18.0/#files) | Tests only | License | `Apache-2.0` |

The asyncua wheel includes `COPYING` and declares the “or later” option in its
metadata. Its `wait-for2` dependency applies only below Python 3.12. No optional
extras are enabled. The cffi license file spells out MIT No Attribution.
The python-dateutil wheel declares BSD-3-Clause for the whole package. Its
`LICENSE` also offers Apache-2.0 for contributions after 2017-12-01 and
earlier contributions explicitly relicensed by their authors.

Both cryptography wheels include `LICENSE.APACHE` and `LICENSE.BSD`. The
`.dist-info/sboms/sbom.json` in each identifies the bundled OpenSSL library
as [4.1.1, Apache-2.0](https://github.com/openssl/openssl/blob/openssl-4.1.1/LICENSE.txt).
This library is separate from the CLI that generates the test certificates.
The accompanying `cryptography-rust.cyclonedx.json` reports the same 40
component license expressions on both architectures, grouped below.

| License expression | Components |
| --- | ---: |
| `MIT OR Apache-2.0` | 24 |
| `Apache-2.0 OR BSD-3-Clause` | 7 |
| `BSD-3-Clause` | 2 |
| `MIT` | 2 |
| `Apache-2.0` | 1 |
| `Apache-2.0 OR MIT` | 1 |
| `Apache-2.0 OR GPL-2.0-only` | 1 |
| `Apache-2.0 WITH LLVM-exception` | 1 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 1 |

## Recheck the lock

Run from the repository root with CPython 3.12. This verifies both wheel sets
without executing the downloaded code. Compare `pip hash` output with the lock
and the SHA-256 on the linked PyPI file pages when changing versions.

```sh
for arch in aarch64 x86_64; do
  dest="target/s122-wheels/$arch"
  python3.12 -m pip download --only-binary=:all: --require-hashes \
    --platform "manylinux_2_34_$arch" --platform "manylinux_2_28_$arch" \
    --platform "manylinux_2_17_$arch" --dest "$dest" \
    -r interop/asyncua/requirements.txt || exit 1
  python3.12 -m pip hash "$dest"/*.whl
done
```

To build the native image and run the Python tests with line and branch
coverage, run `interop/asyncua/interop.sh build` followed by
`interop/asyncua/interop.sh check`. The test container has networking disabled.
