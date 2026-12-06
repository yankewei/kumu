# Kumu Relay (Cloudflare Workers + Durable Objects)

Zero-config WebSocket & Artifact relay for Kumu Desktop and Kumu Mobile. Runs on the **Cloudflare Workers Free plan ($0/mo)** using SQLite-backed Durable Objects with WebSocket Hibernation.

## Deploy to your own Cloudflare account

```bash
cd relay
npm install
npx wrangler login
npx wrangler deploy
```

Then in the Cloudflare Dashboard (**Workers & Pages → kumu-relay → Settings → Domains & Routes**), bind your custom domain (e.g. `kumu.yankewei.site`).

## Optional: restrict access with a relay key

If you want to keep your deployed relay private to yourself:

```bash
npx wrangler secret put RELAY_ACCESS_KEY
```

Then set the same key in Kumu Desktop's custom relay settings (or `KUMU_RELAY_KEY`). Leave `RELAY_ACCESS_KEY` unset for a public relay.
