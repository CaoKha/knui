// Part of ublock.sh: makes the page scripts of uBlock Origin into resources.json, which the web engine reads.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const folder = process.argv[2];
const ublock = path.join(folder, "uBlock0.chromium");
const load = file => import(pathToFileURL(path.join(ublock, "js", file)));

// Page scripts are functions that name the functions they use. Lists call them by name.
const { registeredScriptlets } = await load("resources/base.js");
await load("resources/scriptlets.js");
const base64 = data => Buffer.from(data).toString("base64");
const resources = registeredScriptlets.map(({ name, aliases = [], fn, dependencies = [], requiresTrust }) => ({
  name,
  aliases,
  kind: { mime: name.endsWith(".fn") ? "fn/javascript" : "application/javascript" },
  content: base64(fn.toString()),
  dependencies,
  ...(requiresTrust && { permission: 1 }),
}));

// Harmless files that a page gets in place of blocked ones that it can't do without.
const types = {
  css: "text/css", gif: "image/gif", html: "text/html", js: "application/javascript", json: "application/json",
  mp3: "audio/mp3", mp4: "video/mp4", png: "image/png", txt: "text/plain", xml: "text/xml",
};
const names = new Set(resources.flatMap(({ name, aliases }) => [name, ...aliases]));
const { default: replacements } = await load("redirect-resources.js");
for (const [name, { alias = [], params }] of replacements) {
  // Those with parameters are pages of the extension itself.
  if (params || names.has(name)) continue;
  resources.push({
    name,
    aliases: [alias].flat().filter(other => !names.has(other)),
    kind: { mime: types[path.extname(name).slice(1)] ?? "text/plain" },
    content: base64(fs.readFileSync(path.join(ublock, "web_accessible_resources", name))),
    dependencies: [],
  });
}
fs.writeFileSync(path.join(folder, "resources.json"), JSON.stringify(resources));
