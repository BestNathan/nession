import { cp, mkdir, readFile, writeFile } from "node:fs/promises";
import { build } from "esbuild";

const pkg = JSON.parse(await readFile("package.json", "utf8"));
const manifest = JSON.parse(await readFile("manifest.json", "utf8"));
const identityFile = new URL("../../crates/nession-chrome-bridge/assets/identities.json", import.meta.url);
const identities = JSON.parse(await readFile(identityFile, "utf8"));
const channel = process.argv[2] ?? "release";
if (!Object.hasOwn(identities, channel)) throw new Error("Unknown Chrome extension build channel");
const identity = identities[channel];
await mkdir("dist", { recursive: true });
await build({
  entryPoints: ["src/background.ts", "src/popup.ts"],
  bundle: true,
  outdir: "dist",
  target: "chrome120",
  define: { __NESSION_NATIVE_HOST__: JSON.stringify(identity.host) },
});
await writeFile("dist/manifest.json", JSON.stringify({ ...manifest, version: pkg.version, key: identity.public_key }, null, 2));
await cp("popup.html", "dist/popup.html");
await cp("popup.css", "dist/popup.css");
