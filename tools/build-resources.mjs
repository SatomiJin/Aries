// Turns uBlock Origin's scriptlets and redirect stand-ins into the JSON that adblock-rust reads.
// Usage: node build-resources.mjs <uBlock source dir> <output.json>
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const [src, out] = process.argv.slice(2);
const load = (p) => import(pathToFileURL(path.resolve(src, p)).href);
await load("src/js/resources/scriptlets.js");
const { registeredScriptlets } = await load("src/js/resources/base.js");
const redirects = (await load("src/js/redirect-resources.js")).default;

const list = [];
for (const s of registeredScriptlets) {
  list.push({
    name: s.name,
    aliases: s.aliases ?? [],
    kind: { mime: s.name.endsWith(".fn") ? "fn/javascript" : "application/javascript" },
    content: Buffer.from(s.fn.toString()).toString("base64"),
    dependencies: s.dependencies ?? [],
    permission: s.requiresTrust ? 1 : 0,
  });
}
const mimes = { js: "application/javascript", css: "text/css", gif: "image/gif", png: "image/png", html: "text/html",
  json: "application/json", mp3: "audio/mp3", mp4: "video/mp4", txt: "text/plain", xml: "text/xml" };
const taken = new Set(list.flatMap((r) => [r.name, ...r.aliases]));
for (const [name, info] of redirects) {
  const file = path.join(src, "src/web_accessible_resources", name);
  const mime = mimes[name.split(".").pop()];
  if (!mime || !fs.existsSync(file) || taken.has(name)) { console.log("skip", name); continue; }
  const aliases = [info.alias ?? []].flat().filter((a) => !taken.has(a));
  list.push({ name, aliases, kind: { mime }, content: fs.readFileSync(file).toString("base64") });
}
fs.writeFileSync(out, JSON.stringify(list));
console.log(registeredScriptlets.length, "scriptlets,", list.length, "resources,", fs.statSync(out).size, "bytes");
