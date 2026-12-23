# Tests

The test suite is primarily for testing the servers for API conformity, and only secondarily for
testing the JavaScript library.

The test currently builds and tests two versions of the server:

- Native server without authentication
- Native server with authentication

(TODO: Cloudflare worker)

# S3 Config

If _ALL FIVE_ of the following env vars are set, tests
with S3 as the storage backend will also be run.

- Y_SWEET_S3_ACCESS_KEY_ID
- Y_SWEET_S3_SECRET_KEY
- Y_SWEET_S3_REGION
- Y_SWEET_S3_BUCKET_PREFIX
- Y_SWEET_S3_BUCKET_NAME

For an S3 server other than AWS, set Y_SWEET_S3_ENDPOINT as well. Each run saves its documents in a
new folder below the prefix, and doesn't delete them.

`./test-with-seaweedfs.sh` runs the tests with [SeaweedFS](https://github.com/seaweedfs/seaweedfs).
It starts SeaweedFS in Docker, sets all of these env vars, and removes the container afterwards. It
fails if the tests didn't save anything in S3. CI runs the tests with this script.
