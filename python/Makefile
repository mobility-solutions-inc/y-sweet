.PHONY: check lint typecheck format format-check test

check:
	uv lock --check
	$(MAKE) lint format-check typecheck

lint:
	uv run --locked ruff check --config pyproject.toml . ../tests

typecheck:
	uv run --locked pyrefly check --config pyproject.toml src tests ../tests/*.py

format:
	uv run --locked ruff check --fix --config pyproject.toml . ../tests
	uv run --locked ruff format --config pyproject.toml . ../tests

format-check:
	uv run --locked ruff format --check --config pyproject.toml . ../tests

test:
	uv run --locked pytest
