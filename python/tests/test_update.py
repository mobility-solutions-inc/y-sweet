"""Regression tests for update context lifecycle handling."""

import pycrdt
import pytest

from y_sweet_sdk import DocConnection


class RecordingConnection(DocConnection):
    def __init__(self) -> None:
        """Create a connection that records updates without making HTTP requests."""
        super().__init__({"baseUrl": "http://localhost:8080", "docId": "test"})
        self.updates: list[bytes] = []

    def get_as_update(self) -> bytes:
        return pycrdt.Doc().get_update()

    def update_doc(self, update: bytes) -> None:
        self.updates.append(update)


def test_exception_does_not_send_update() -> None:
    connection = RecordingConnection()
    message = "Abort changes"

    with pytest.raises(ValueError, match=message), connection.for_update():
        raise ValueError(message)

    assert connection.updates == []


def test_exit_requires_entered_context() -> None:
    connection = RecordingConnection()
    context = connection.for_update()

    with pytest.raises(RuntimeError, match="must be entered"):
        context.__exit__(None, None, None)

    assert connection.updates == []
