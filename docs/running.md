# Running a Y-Sweet server

You can run a Y-Sweet server on your own computer while you develop, and on your own server in production.

## Running a dev server

If you have `npm`, the fastest way to run a local server is with `npx`:

```bash
npx y-sweet@latest serve
```

This will download the Y-Sweet server if you do not already have it, and run it.

By default, `y-sweet serve` does not write data to disk. You can specify a directory to persist data to, like this:

```bash
npx y-sweet@latest serve /path/to/data
```

If the directory starts with `s3://`, Y-Sweet will treat it as an S3-compatible bucket path. In this case, Y-Sweet will pick up your local AWS credentials from the environment. If you do not have AWS credentials set up, you can set them up with `aws configure`.

## Running a production server

In production, the server needs a key, a place to save documents, and HTTPS. This example runs it with Docker Compose and uses [Caddy](https://caddyserver.com) for HTTPS.

You need a machine with Docker, and a domain that points to it. Ports 80 and 443 must be open.

1. Create a key for the server:

   ```bash
   npx y-sweet@latest gen-auth
   ```

   This prints a `y-sweet serve --auth` command that ends with the key. Keep the key secret, because anyone who has it can open every document.

2. On the machine, save this as `docker-compose.yml`. Replace `YOUR_KEY` with the key, and `y-sweet.example.com` with your domain in both places.

   ```yaml
   services:
     y-sweet:
       image: ghcr.io/mobility-solutions-inc/y-sweet:latest
       restart: unless-stopped
       command: y-sweet serve /data --host 0.0.0.0
       environment:
         Y_SWEET_AUTH: "YOUR_KEY"
         Y_SWEET_URL_PREFIX: "https://y-sweet.example.com"
       volumes:
         - ./data:/data

     caddy:
       image: caddy:2
       restart: unless-stopped
       command: caddy reverse-proxy --from y-sweet.example.com --to y-sweet:8080
       ports:
         - "80:80"
         - "443:443"
       volumes:
         - ./caddy:/data
   ```

   Documents are saved in `./data`, and Caddy's certificates in `./caddy`.

3. Start the server and read its log:

   ```bash
   docker compose up -d
   docker compose logs y-sweet
   ```

   The log shows a connection string, like `yss://<server token>@y-sweet.example.com/`. Your app uses it to connect to the server, so keep it secret too.

4. Give your app the connection string. Apps made with `create-y-sweet-app` read it from the `CONNECTION_STRING` environment variable.

5. In `docker-compose.yml`, add `--prod` to the end of the server's `command`. This keeps the connection string out of the log, and hides error details from clients. Then restart the server:

   ```bash
   docker compose up -d
   ```

## Docker Image

The latest Docker image is available as `ghcr.io/mobility-solutions-inc/y-sweet:latest`. You can find a [list of images here](https://github.com/mobility-solutions-inc/y-sweet/pkgs/container/y-sweet).
