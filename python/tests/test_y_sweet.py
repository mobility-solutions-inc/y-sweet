"""Note: These tests require the y-sweet server to be running."""

import unittest

import pycrdt

from y_sweet_sdk import DocumentManager, YSweetError

from .server import Server


class TestYSweet(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        Server.build()

    def setUp(self) -> None:
        self.test_id = self.id().split(".")[-1]
        self.server = Server(self.test_id)
        self.connection_string = self.server.connection_string

    def tearDown(self) -> None:
        self.server.shutdown()

    def test_create_doc(self) -> None:
        doc = DocumentManager(self.connection_string)
        name = "test-doc"
        result = doc.create_doc(name)
        self.assertEqual(result["docId"], name)

    def test_get_client_token(self) -> None:
        doc = DocumentManager(self.connection_string)

        # getting a non-existent token should raise an error
        nonexistent = "nonexistent"
        with self.assertRaises(YSweetError):
            doc.get_client_token(nonexistent)

        existing = "existing"
        doc.create_doc(existing)
        result = doc.get_client_token(existing)
        self.assertEqual(result["docId"], existing)

    def test_get_url(self) -> None:
        doc = DocumentManager(self.connection_string)
        name = "test-doc"

        doc.get_websocket_url(name)

    def test_get_update(self) -> None:
        dm = DocumentManager(self.connection_string)
        name = "test-doc"
        dm.create_doc(name)
        conn = dm.get_connection(name)

        # Generate an update to apply
        doc = pycrdt.Doc()
        text = doc.get("text", type=pycrdt.Text)
        text.insert(0, "Hello, world!")

        # Get the update
        update = doc.get_update()

        conn.update_doc(update)

        # Get the update from the server
        update = conn.get_as_update()
        doc2 = pycrdt.Doc()
        doc2.apply_update(update)
        text2 = doc2.get("text", type=pycrdt.Text)
        self.assertEqual(text2.to_py(), "Hello, world!")

    def test_get_update_direct(self) -> None:
        dm = DocumentManager(self.connection_string)
        name = "test-doc"
        dm.create_doc(name)

        # Generate an update to apply
        doc = pycrdt.Doc()
        text = doc.get("text", type=pycrdt.Text)
        text.insert(0, "Hello, world!")

        # Get the update
        update = doc.get_update()

        dm.update_doc(name, update)

        # Get the update from the server
        update = dm.get_doc_as_update(name)
        doc2 = pycrdt.Doc()
        doc2.apply_update(update)
        text2 = doc2.get("text", type=pycrdt.Text)
        self.assertEqual(text2.to_py(), "Hello, world!")

    def test_update_context(self) -> None:
        dm = DocumentManager(self.connection_string)
        name = "test-doc"
        dm.create_doc(name)
        conn = dm.get_connection(name)

        with conn.for_update() as doc:
            text = doc.get("text", type=pycrdt.Text)
            text.insert(0, "Hello, world!")

        update = dm.get_doc_as_update(name)
        doc2 = pycrdt.Doc()
        doc2.apply_update(update)
        text2 = doc2.get("text", type=pycrdt.Text)
        self.assertEqual(text2.to_py(), "Hello, world!")


if __name__ == "__main__":
    unittest.main()
