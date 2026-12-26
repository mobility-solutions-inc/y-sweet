#!/bin/sh

# Runs the tests with SeaweedFS as the S3 server. Needs Docker.

set -e
cd "$(dirname "$0")"

export Y_SWEET_S3_ACCESS_KEY_ID=test
export Y_SWEET_S3_SECRET_KEY=test-secret
export Y_SWEET_S3_REGION=us-east-1
export Y_SWEET_S3_BUCKET_PREFIX=testing
export Y_SWEET_S3_BUCKET_NAME=y-sweet

# Docker picks a free port.
container=$(docker run -d -p 127.0.0.1::8333 \
  -e AWS_ACCESS_KEY_ID="$Y_SWEET_S3_ACCESS_KEY_ID" \
  -e AWS_SECRET_ACCESS_KEY="$Y_SWEET_S3_SECRET_KEY" \
  -e S3_BUCKET="$Y_SWEET_S3_BUCKET_NAME" \
  chrislusf/seaweedfs:4.59@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef \
  mini -master.telemetry=false)
trap 'docker rm -fv "$container" > /dev/null' EXIT
trap 'exit 1' HUP INT TERM

# Requests the bucket. Takes extra options for curl.
bucket() {
  docker exec "$container" curl -sf "$@" \
    --aws-sigv4 "aws:amz:$Y_SWEET_S3_REGION:s3" \
    --user "$Y_SWEET_S3_ACCESS_KEY_ID:$Y_SWEET_S3_SECRET_KEY" \
    "http://localhost:8333/$Y_SWEET_S3_BUCKET_NAME"
}

# Wait for the bucket. SeaweedFS creates it a moment after it starts to answer.
if ! bucket -I -o /dev/null --retry 60 --retry-delay 1 --retry-all-errors; then
  docker logs "$container"
  exit 1
fi

Y_SWEET_S3_ENDPOINT=http://$(docker port "$container" 8333)
export Y_SWEET_S3_ENDPOINT

npm test

# The tests would also pass if they stopped using S3.
if ! bucket | grep -q '<Key>'; then
  echo "The tests passed, but didn't save anything in S3." >&2
  exit 1
fi
