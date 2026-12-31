import { cp, mkdir, readFile, writeFile } from "node:fs/promises";
import { build } from "esbuild";

function toMv3Version(raw) {
  const match = String(raw ?? "").trim().match(/^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/);
  if (!match) {
    throw new Error(`Invalid Nession release version for MV3 manifest: ${raw}`);
  }
  const parts = match.slice(1).map((part) => Number(part));
  if (parts.some((n) => !Number.isInteger(n) || n < 0 || n > 65535)) {
    throw new Error(`MV3 manifest version component out of range (0..65535): ${raw}`);
  }
  return parts.join(".");
}

const webPkg = JSON.parse(await readFile(new URL("../../web/package.json", import.meta.url), "utf8"));
const compatibleNession = process.env.NESSION_COMPATIBLE_VERSION ?? webPkg.version;
const extensionVersion = toMv3Version(compatibleNession);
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
  define: {
    __NESSION_NATIVE_HOST__: JSON.stringify(identity.host),
    __NESSION_EXTENSION_VERSION__: JSON.stringify(extensionVersion),
    __NESSION_COMPATIBLE_VERSION__: JSON.stringify(compatibleNession),
  },
});
await writeFile("dist/manifest.json", JSON.stringify({ ...manifest, version: extensionVersion, key: identity.public_key }, null, 2));
await cp("popup.html", "dist/popup.html");
await cp("popup.css", "dist/popup.css");
