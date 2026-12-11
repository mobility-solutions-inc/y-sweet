"""Errors returned by the Y-Sweet server."""


class YSweetError(Exception):
    """An error response from a Y-Sweet server."""

    def __init__(self, cause: dict[str, str | int]) -> None:
        """Preserve the server error and format its message."""
        self.cause = cause
        super().__init__(self.get_message(cause))

    @staticmethod
    def get_message(payload: dict[str, str | int]) -> str:
        """Describe a server error payload.

        Returns:
            A human-readable error message.
        """
        code = payload["code"]
        if code == "ServerRefused":
            return f"Server refused connection. URL: {payload['url']}"
        if code == "ServerError":
            return f"Server responded with {payload['status']} {payload['message']}. URL: {payload['url']}"
        if code == "NoAuthProvided":
            return "No auth provided"
        if code == "InvalidAuthProvided":
            return "Invalid auth provided"
        return str(payload["message"])
