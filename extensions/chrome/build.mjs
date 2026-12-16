import { cp, mkdir, readFile, writeFile } from "node:fs/promises";
import { build } from "esbuild";

const pkg = JSON.parse(await readFile("package.json", "utf8"));
const manifest = JSON.parse(await readFile("manifest.json", "utf8"));
await mkdir("dist", { recursive: true });
await build({
  entryPoints: ["src/background.ts", "src/popup.ts"],
  bundle: true,
  outdir: "dist",
  target: "chrome120",
});
await writeFile("dist/manifest.json", JSON.stringify({ ...manifest, version: pkg.version }, null, 2));
await cp("popup.html", "dist/popup.html");
await cp("popup.css", "dist/popup.css");
