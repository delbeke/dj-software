// Gather the licence texts of the code inside the two programs, for the
// installer: node scripts/licences.mjs <output file>
//
// Only what ends up in the programs counts, so build and test dependencies
// are left out.

import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const ui = join(root, "ui");
const output = process.argv[2];
if (!output) throw new Error("Give the file to write.");

const TARGET = "x86_64-pc-windows-msvc";
const PROGRAMS = [
  { manifest: join(root, "Cargo.toml"), name: "dj-host" },
  { manifest: join(ui, "src-tauri", "Cargo.toml"), name: "dj-screen" },
];
/** What Vite puts in the page, and the package that brings it in. */
const PAGE = [
  ["svelte"],
  ["clsx", "svelte"],
  ["esm-env", "svelte"],
  ["@tauri-apps/api"],
  ["@tauri-apps/plugin-dialog"],
];

const parts = new Map();

for (const program of PROGRAMS) {
  const args = ["metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET];
  const text = execFileSync("cargo", [...args, "--manifest-path", program.manifest], { maxBuffer: 1 << 28, encoding: "utf8" });
  const { packages, resolve } = JSON.parse(text);
  const known = new Map(packages.map((item) => [item.id, item]));
  const needs = new Map(resolve.nodes.map((node) => [node.id, node.deps]));
  const waiting = [packages.find((item) => item.name === program.name).id];
  const seen = new Set(waiting);
  while (waiting.length) {
    const id = waiting.pop();
    const item = known.get(id);
    // A package without a source is one of ours.
    if (item.source) {
      parts.set(`${item.name} ${item.version}`, {
        licence: item.license ?? "see its text",
        authors: item.authors,
        source: item.repository ?? `https://crates.io/crates/${item.name}`,
        folder: dirname(item.manifest_path),
      });
    }
    for (const dep of needs.get(id)) {
      if (seen.has(dep.pkg) || !dep.dep_kinds.some((kind) => kind.kind === null)) continue;
      seen.add(dep.pkg);
      waiting.push(dep.pkg);
    }
  }
}

for (const [name, parent] of PAGE) {
  // pnpm puts the dependencies of a package beside its real folder.
  const folder = parent
    ? join(realpathSync(join(ui, "node_modules", parent)), "..", name)
    : realpathSync(join(ui, "node_modules", name));
  const item = JSON.parse(readFileSync(join(folder, "package.json"), "utf8"));
  const author = typeof item.author === "string" ? item.author : item.author?.name;
  parts.set(`${name} ${item.version}`, {
    licence: item.license,
    authors: author ? [author] : [],
    source: `https://www.npmjs.com/package/${name}`,
    folder,
  });
}

/** Many packages carry the same text, so each text is printed once. */
const texts = new Map();
const names = [...parts.keys()].sort((a, b) => a.localeCompare(b));
const lines = [];
for (const name of names) {
  const part = parts.get(name);
  const files = readdirSync(part.folder, { withFileTypes: true })
    .filter((file) => file.isFile() && /^(licen[cs]e|copying|copyright|notice|unlicense)/i.test(file.name))
    .map((file) => readFileSync(join(part.folder, file.name), "utf8").replace(/\r\n/g, "\n").trim());
  for (const text of files) {
    if (!texts.has(text)) texts.set(text, []);
    texts.get(text).push(name);
  }
  const by = files.length || !part.authors.length ? "" : `, by ${part.authors.map((name) => name.replace(/ *<.*?>/, "")).join(", ")}`;
  lines.push(`${name}: ${part.licence}${by}\n  ${part.source}`);
}

const rule = "=".repeat(78);
const page = [
  readFileSync(join(root, "LICENSE"), "utf8").trim(),
  rule,
  "DJ contains the packages below. The source code of each is at its address.\nThe texts of their licences follow the list.",
  lines.join("\n"),
  ...[...texts].map(([text, users]) => `${rule}\n${users.join(", ")}\n${rule}\n\n${text}`),
].join("\n\n");
writeFileSync(output, `${page}\n`.replace(/\n/g, "\r\n"));
console.log(`${names.length} packages, ${texts.size} licence texts`);
