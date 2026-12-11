"""Manage documents and obtain tokens from a Y-Sweet server."""

import secrets
import string
from http import HTTPStatus
from typing import cast
from urllib.parse import unquote, urlparse

import requests

from .connection import DocConnection
from .error import YSweetError


class DocumentManager:
    """Manage documents on a Y-Sweet server."""

    def __init__(self, connection_string: str) -> None:
        """Connect to the server described by a Y-Sweet connection string."""
        parsed_url = urlparse(connection_string)
        self.token = parsed_url.username and unquote(parsed_url.username)

        protocol = "http" if parsed_url.scheme == "ys" else "https"
        self.base_url = f"{protocol}://{parsed_url.netloc}{parsed_url.path}".rstrip("/")

    def _do_request(
        self, path: str, method: str = "GET", data: dict[str, str] | None = None
    ) -> requests.Response:
        url = f"{self.base_url}/{path}"
        headers = {"Authorization": f"Bearer {self.token}"} if self.token else {}

        try:
            response = requests.request(
                method,
                url,
                headers=headers,
                json=data,
                timeout=30,
                params={
                    "z": "".join(
                        secrets.choice(string.ascii_lowercase + string.digits) for _ in range(8)
                    )
                },
            )
            response.raise_for_status()
        except requests.RequestException as e:
            if isinstance(e, requests.ConnectionError):
                raise YSweetError({"code": "ServerRefused", "url": url}) from e
            if isinstance(e, requests.HTTPError):
                if e.response.status_code == HTTPStatus.UNAUTHORIZED:
                    if self.token:
                        raise YSweetError({"code": "InvalidAuthProvided"}) from e
                    raise YSweetError({"code": "NoAuthProvided"}) from e
                if e.response.status_code == HTTPStatus.NOT_FOUND:
                    raise YSweetError({
                        "code": "NotFound",
                        "status": e.response.status_code,
                        "message": e.response.reason,
                        "url": url,
                    }) from e
                raise YSweetError({
                    "code": "ServerError",
                    "status": e.response.status_code,
                    "message": e.response.reason,
                    "url": url,
                }) from e
            raise YSweetError({"code": "Unknown", "message": str(e)}) from e
        except Exception as e:
            raise YSweetError({"code": "Unknown", "message": str(e)}) from e

        return response

    def check_store(self) -> dict[str, bool | str]:
        """Check whether the server can access its backing store.

        Returns:
            The server store status.
        """
        return cast("dict[str, bool | str]", self._do_request("check_store").json())

    def create_doc(self, doc_id: str | None = None) -> dict[str, str]:
        """Create a document with an optional ID.

        Returns:
            The ID of the created document.
        """
        data = {"docId": doc_id} if doc_id else {}
        return cast("dict[str, str]", self._do_request("doc/new", method="POST", data=data).json())

    def get_client_token(self, doc_id: str | dict[str, str]) -> dict[str, str]:
        """Obtain a client token for an existing document.

        Returns:
            The client token and document connection details.
        """
        if isinstance(doc_id, dict):
            doc_id = doc_id["docId"]
        return cast(
            "dict[str, str]", self._do_request(f"doc/{doc_id}/auth", method="POST", data={}).json()
        )

    def get_or_create_doc_and_token(self, doc_id: str | None = None) -> dict[str, str]:
        """Create a document if needed and return its client token.

        Returns:
            The client token and document connection details.
        """
        result = self.create_doc(doc_id)
        return self.get_client_token(result)

    def get_doc_as_update(self, doc_id: str) -> bytes:
        """Retrieve a document as a Yjs update.

        Returns:
            The document encoded as a Yjs update.
        """
        connection = self.get_connection(doc_id)
        return connection.get_as_update()

    def update_doc(self, doc_id: str, update: bytes) -> None:
        """Apply a Yjs update to a document."""
        connection = self.get_connection(doc_id)
        connection.update_doc(update)

    def get_websocket_url(self, doc_id: str) -> str:
        """Return an authenticated WebSocket URL for a document."""
        self.create_doc(doc_id)
        conn = self.get_client_token(doc_id)

        url = conn["url"]
        token = conn.get("token")
        doc_id = conn["docId"]

        if token:
            return f"{url}/{doc_id}?token={token}"
        return f"{url}/{doc_id}"

    def get_connection(self, doc_id: str) -> DocConnection:
        """Return a connection for reading and updating a document."""
        return DocConnection(self.get_client_token(doc_id))


def get_or_create_doc_and_token(
    connection_string: str, doc_id: str | None = None
) -> dict[str, str]:
    """Manage a document using the supplied connection string.

    Returns:
        The server response for this document.
    """
    manager = DocumentManager(connection_string)
    return manager.get_or_create_doc_and_token(doc_id)


def get_client_token(connection_string: str, doc_id: str | dict[str, str]) -> dict[str, str]:
    """Manage a document using the supplied connection string.

    Returns:
        The server response for this document.
    """
    manager = DocumentManager(connection_string)
    return manager.get_client_token(doc_id)


def create_doc(connection_string: str, doc_id: str | None = None) -> dict[str, str]:
    """Manage a document using the supplied connection string.

    Returns:
        The server response for this document.
    """
    manager = DocumentManager(connection_string)
    return manager.create_doc(doc_id)
