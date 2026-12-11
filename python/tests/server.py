import re
import subprocess
from os import environ
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parents[2] / "crates" / "y-sweet"


class Server:
    @staticmethod
    def build() -> None:
        subprocess.run(
            ["cargo", "build"],
            cwd=BASE_DIR,
            check=True,
        )

    def __init__(self, test_id: str) -> None:
        """Start a server with a separate data directory for this test.

        Raises:
            RuntimeError: If the server exits before reporting its connection string.
        """
        self.data_dir = Path(__file__).resolve().parents[1] / "test-out" / test_id
        self.connection_string = ""
        process = subprocess.Popen(
            ["cargo", "run", "--", "serve", str(self.data_dir), "--port", "0"],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            cwd=BASE_DIR,
            env={"Y_SWEET_LOG_JSON": "true", **environ},
            text=True,
            bufsize=1,
        )
        self.process: subprocess.Popen[str] | None = process
        assert process.stdout is not None

        # Wait for connection string in the output
        while process.poll() is None:
            line = process.stdout.readline()
            match = re.search(r"CONNECTION_STRING=([^ ]+)", line)
            if match:
                self.connection_string = match.group(1).strip()
                break

        if not self.connection_string:
            self.shutdown()
            msg = "Server failed to start and provide connection string"
            raise RuntimeError(msg)

    def shutdown(self) -> None:
        if self.process:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
            if self.process.stdout is not None:
                self.process.stdout.close()

            # Clean up the process
            self.process = None
