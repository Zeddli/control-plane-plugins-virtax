"""The API reached from the outside over TLS, with a certificate of the cluster's own CA that has no authority key
identifier, as the leaf certificates of clusters made before such keys were given have: the connection takes it on
every Python the SDK takes, and the SDK's own look at a certificate, when the API is slow to answer, never says "not
trusted" of one the connection takes (Python 3.13 turned on X.509 strict checks in its default TLS context)."""

from __future__ import annotations

import asyncio
import contextlib
import pathlib
import ssl
import subprocess
from collections.abc import Iterator

import grpc
import pytest

import virtax
from virtax._dial import dialing
from virtax._proto.virtax.machine import model_pb2


@pytest.fixture
def certificates(tmp_path: pathlib.Path) -> Iterator[pathlib.Path]:
    """A CA, and a leaf for localhost it signed with no authority key identifier, made with openssl."""

    (tmp_path / "ext").write_text(
        "subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n"
        "subjectKeyIdentifier=none\nauthorityKeyIdentifier=none\n"
    )
    yield tmp_path


@pytest.fixture
def signed(certificates: pathlib.Path) -> pathlib.Path:
    def run(*arguments: str) -> None:
        subprocess.run(["openssl", *arguments], cwd=certificates, check=True, capture_output=True)

    run(
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "2",
        "-subj",
        "/CN=cluster-ca",
    )
    run(
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        "leaf.key",
        "-out",
        "leaf.csr",
        "-subj",
        "/CN=localhost",
    )
    run(
        "x509",
        "-req",
        "-in",
        "leaf.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "leaf.pem",
        "-days",
        "2",
        "-extfile",
        "ext",
    )
    shown = subprocess.run(
        ["openssl", "x509", "-in", "leaf.pem", "-noout", "-text"],
        cwd=certificates,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    assert "Authority Key Identifier" not in shown, "the leaf has none, as the cluster's older ones"
    return certificates


@contextlib.contextmanager
def outside(port: int, roots: bytes) -> Iterator[None]:
    before = (dialing.outside_port, dialing.outside_roots)
    dialing.outside_port, dialing.outside_roots = port, roots
    try:
        yield
    finally:
        dialing.outside_port, dialing.outside_roots = before


def test_the_connection_takes_a_certificate_without_an_authority_key_identifier(signed: pathlib.Path) -> None:
    async def run() -> None:
        def get(request: bytes, context: object) -> bytes:
            return model_pb2.Network(id="net_n1", name="office").SerializeToString()

        handler = grpc.method_handlers_generic_handler(
            "virtax.control.network.Network",
            {"Get": grpc.unary_unary_rpc_method_handler(get)},
        )
        server = grpc.aio.server()
        server.add_generic_rpc_handlers((handler,))
        credentials = grpc.ssl_server_credentials(
            [((signed / "leaf.key").read_bytes(), (signed / "leaf.pem").read_bytes())]
        )
        port = server.add_secure_port("127.0.0.1:0", credentials)
        await server.start()
        try:
            with outside(port, (signed / "ca.pem").read_bytes()):
                async with virtax.AsyncClient("https://localhost") as client:
                    network = await asyncio.wait_for(client.network.get("net_n1"), 10)
                    assert network.name == "office"
        finally:
            await server.stop(None)

    asyncio.run(run())


def test_a_slow_api_is_not_said_to_show_an_untrusted_certificate_the_connection_takes(signed: pathlib.Path) -> None:
    """The API completes TLS and then says nothing: after its first second the SDK looks at the certificate to say
    why, and must find nothing wrong with one the connection takes. The call goes on waiting."""

    async def run() -> None:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(signed / "leaf.pem", signed / "leaf.key")
        context.set_alpn_protocols(["h2"])
        held: list[asyncio.StreamWriter] = []

        async def silent(_: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            held.append(writer)

        server = await asyncio.start_server(silent, "127.0.0.1", 0, ssl=context)
        port = server.sockets[0].getsockname()[1]
        try:
            with outside(port, (signed / "ca.pem").read_bytes()):
                async with virtax.AsyncClient("https://localhost") as client:
                    with pytest.raises(asyncio.TimeoutError):
                        await asyncio.wait_for(client.network.get("net_n1"), 3)
        finally:
            for writer in held:
                writer.close()
            server.close()

    asyncio.run(run())


def test_a_slow_api_whose_certificate_no_trusted_ca_signed_is_still_said_untrusted(signed: pathlib.Path) -> None:
    """The look still says why where it should: a certificate of a CA the client does not trust is refused as such."""
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "other.key",
            "-out",
            "other.pem",
            "-days",
            "2",
            "-subj",
            "/CN=another-ca",
        ],
        cwd=signed,
        check=True,
        capture_output=True,
    )

    async def run() -> None:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(signed / "leaf.pem", signed / "leaf.key")
        context.set_alpn_protocols(["h2"])
        held: list[asyncio.StreamWriter] = []

        async def silent(_: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            held.append(writer)

        server = await asyncio.start_server(silent, "127.0.0.1", 0, ssl=context)
        port = server.sockets[0].getsockname()[1]
        try:
            with outside(port, (signed / "other.pem").read_bytes()):
                async with virtax.AsyncClient("https://localhost") as client:
                    with pytest.raises(virtax.Unavailable) as refused:
                        await asyncio.wait_for(client.network.get("net_n1"), 10)
                    assert isinstance(refused.value.failure, virtax.CertificateRefused), refused.value.failure
        finally:
            for writer in held:
                writer.close()
            server.close()

    asyncio.run(run())
