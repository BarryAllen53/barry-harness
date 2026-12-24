import { join } from "node:path"
import { startRouter } from "./node_modules/freebuff2api/router/server.ts"

process.stdin.on("end", () => process.exit(0))
process.stdin.resume()

const profile = join(process.env.HOME, ".config", "manicode", "credentials.json")
const credentials = await Bun.file(profile).json()
if (credentials.default?.tokenStore === "keychain") {
  const session = await Bun.secrets.get({ service: "freebuff-cli", name: profile })
  if (!session) process.exit(1)
  process.env.FREEBUFF_TOKEN = session
}
try {
  await startRouter({
    host: "127.0.0.1",
    port: 8787,
    routerKey: process.env.ROUTER_KEY,
    freebuff: { loginHost: "https://freebuff.com", apiHost: "https://www.codebuff.com" }
  })
} finally {
  delete process.env.FREEBUFF_TOKEN
}
