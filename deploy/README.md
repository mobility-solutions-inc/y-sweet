This shows an example deployment using Docker Compose. This is suitable for setups where one y-sweet server is
sufficient to handle the scale of requests.

To run it locally:

1. Create a key for the server:

   ```bash
   npx y-sweet@latest gen-auth --json
   ```

2. Next to `docker-compose.yml`, create a file named `.env` with the two values from step 1:

   ```bash
   Y_SWEET_AUTH=<private_key>
   Y_SWEET_SERVER_TOKEN=<server_token>
   ```

   Keep this file secret, because anyone who has the key can open every document.

3. Run `docker compose up`, and open http://localhost in your browser.

To use a custom domain with HTTPS, follow the commented instructions in `Caddyfile`.
