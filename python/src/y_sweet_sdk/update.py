"""Apply document changes through a context manager."""

from types import TracebackType
from typing import TYPE_CHECKING, Literal

if TYPE_CHECKING:
    # Avoid circular import
    from .connection import DocConnection

import pycrdt


class UpdateContext:
    """Retrieve a document, apply updates, and send changes to the server.

    Usage:

    ```python
    import pycrdt

    dm = DocumentManager(CONNECTION_STRING)
    conn = dm.get_connection("my-doc")

    with conn.for_update() as doc:
        my_map = doc.get("my-map", type=pycrdt.Map)
        my_map['foo'] = 'bar'
    ```
    """

    def __init__(self, conn: "DocConnection") -> None:
        """Keep the connection used to fetch and update the document."""
        self.conn = conn
        self.doc: pycrdt.Doc | None = None
        self.state: bytes | None = None

    def __enter__(self) -> pycrdt.Doc:
        """Retrieve the document and remember its initial state.

        Returns:
            The document to update inside the context.
        """
        update = self.conn.get_as_update()
        self.doc = pycrdt.Doc()
        self.doc.apply_update(update)
        self.state = self.doc.get_state()
        return self.doc

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
    ) -> Literal[False]:
        """Send changes when the context exits without an exception.

        Returns:
            False so exceptions from the context are propagated.

        Raises:
            RuntimeError: If the context has not been entered.
        """
        if exc_type is not None:
            return False

        if self.doc is None or self.state is None:
            msg = "Update context must be entered before it can be exited"
            raise RuntimeError(msg)

        update = self.doc.get_update(self.state)
        self.conn.update_doc(update)
        return False
