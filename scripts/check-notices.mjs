// Run with --write to refresh Home after reviewing the source records.
// Each files.sha256 row binds a digest, a parts.json ID and a repository path,
// separated by two spaces. Review new files against the package before adding rows.
// crates.tsv holds name, version and the licence field from the corresponding
// crates.io package Cargo.toml. npm records the same fields in package-lock.json.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const read = file => readFileSync(resolve(root, file), "utf8");
const home = "capsules/home/browser/settings/assets/notices.json";
const records = JSON.parse(read("scripts/notices/parts.json"));
const media = /\.(?:woff2?|[ot]tf|ttc|otc|eot|pfa|pfb|bdf|png|apng|jpe?g|jfif|jp2|jxl|svgz?|webp|avif|bmp|gif|tiff?|heic|heif|ico|icns|cur|rgb|psd|flac|aiff?|wav|mp[234]|m4[as]|aac|ogg|oga|opus|web[am]|mov|midi?|mod|xm|gba|gbc?|wasm)$/i;
const outside = /(?:^|\/)(?:vendor(?:ed)?|third[-_]party|upstream|external|node_modules)\/|\.(?:min\.[cm]?js|min\.css|tgz|tar(?:\.(?:xz|gz|bz2|zst))?|zip|jar|crate|whl|dylib|so|dll)$/i;
const needsRecord = path => media.test(path) || outside.test(path);
const digest = file => createHash("sha256").update(readFileSync(resolve(root, file))).digest("hex");

function checkPackages(paths) {
  const crates = new Set(read("scripts/notices/crates.tsv").trimEnd().split("\n").map(line => {
    const [name, version, licence] = line.split("\t");
    if (!name || !version || !licence) throw Error("Incomplete crate notice: " + line);
    return name + "@" + version;
  }));
  for (const path of paths) {
    if (outside.test(path)) continue; // The parent source record covers the exact vendor tree.
    if (/(^|\/)Cargo\.lock$/.test(path)) {
      for (const part of read(path).split(/^\[\[package\]\]/m).slice(1)) {
        const field = key => part.match(new RegExp('^' + key + '\\s*=\\s*"([^"]+)"', 'm'))?.[1];
        if (!field("source")) continue;
        const id = field("name") + "@" + field("version");
        if (field("source") !== "registry+https://github.com/rust-lang/crates.io-index" || !crates.has(id))
          throw Error(path + ": missing source and licence for " + id);
      }
    }
    if (/(^|\/)package\.json$/.test(path)) {
      const lock = path.replace(/package\.json$/, "package-lock.json");
      if (!paths.has(lock)) throw Error(path + ": missing package records");
      const manifest = JSON.parse(read(path));
      const { packages } = JSON.parse(read(lock));
      for (const dep of Object.keys({...manifest.dependencies, ...manifest.devDependencies, ...manifest.optionalDependencies})) {
        if (!packages["node_modules/" + dep]) throw Error(path + ": missing package " + dep);
      }
    }
    if (/(^|\/)package-lock\.json$/.test(path)) {
      for (const [name, spec] of Object.entries(JSON.parse(read(path)).packages)) {
        if (name && !(spec.version && spec.resolved && spec.integrity && spec.license))
          throw Error(path + ": incomplete package record for " + name);
      }
    }
  }
}

// The release recipes already pin the source and licence for each host.
export function releaseNotices(recipes) {
  const packages = new Map();
  for (const {component, version, platform, root, source, license} of recipes) {
    if (!component || !version || !(source?.url || source?.path) || !source.checksum ||
        !license?.spdx_id || !license.files?.length ||
        !license.files.every(file => file.name && ((file.from_archive && root) ||
          (file.source?.checksum && (file.source.url || file.source.path))))) {
      throw Error(component + ": incomplete release notice");
    }
    const key = component + "@" + version;
    if (!packages.has(key)) packages.set(key, {
      name: component, version, licence: license.spdx_id, sources: new Set(), terms: [],
    });
    const item = packages.get(key);
    if (item.licence !== license.spdx_id) throw Error(key + ": inconsistent release licences");
    item.sources.add(source.url || `${platform} · ${source.path} · ${source.checksum}`);
    for (const file of license.files) {
      if (file.from_archive) {
        item.sources.add(`${platform} · ${root}/${file.from_archive}`);
      } else if (file.source.url) {
        item.sources.add(file.source.url);
      } else {
        const {path, checksum} = file.source;
        const text = read(path);
        if (!text.trim() || "sha256:" + digest(path) !== checksum) throw Error(path + ": unverified licence");
        if (!item.terms.includes(text)) item.terms.push(text);
      }
    }
  }
  return Array.from(packages.values(), ({sources, ...item}) => ({...item, source: [...sources].join("\n")}));
}

export function checkNotices(files, write = false) {
  const paths = new Set(files);
  const inventory = new Map();
  for (const line of read("scripts/notices/files.sha256").trimEnd().split("\n")) {
    const [, hash, id, path] = line.match(/^([a-f0-9]{64})  (\S+)  (.+)$/) || [];
    if (!Object.hasOwn(records, id) || !path || inventory.has(path)) throw Error("Invalid notice entry: " + line);
    inventory.set(path, hash);
  }
  for (const path of paths) {
    if (needsRecord(path) && !inventory.has(path)) throw Error(path + ": missing source and licence record");
  }
  for (const [path, hash] of inventory) {
    if (!paths.has(path) || digest(path) !== hash) throw Error(path + ": source record differs from file");
  }
  checkPackages(paths);
  const notices = [];
  for (const [id, part] of Object.entries(records)) {
    const { name, source, version, licence, record, texts, open } = part;
    if (![name, source, version, licence, record].every(value => typeof value === "string" && value.trim())
        || !source.startsWith("https://") || !inventory.has(record) || !read(record).trim()
        || part.references || !(texts?.length || open || licence === "OPEN"))
      throw Error(id + ": incomplete source or licence");
    const terms = (texts || []).map(path => {
      const text = read(path);
      if (!text.trim() || !inventory.has(path)) throw Error(path + ": unverified licence");
      return text;
    });
    notices.push({name, version, source: [source, part.subset].filter(Boolean).join("\n"),
      licence, open, terms});
  }
  notices.push(...releaseNotices(JSON.parse(read("scripts/release-upstream-recipes.json")).recipes));
  const output = JSON.stringify(notices, null, 2) + "\n";
  if (write) writeFileSync(resolve(root, home), output);
  else if (read(home) !== output) throw Error(home + ": refresh with node scripts/check-notices.mjs --write");
  return inventory.size;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const files = execFileSync("git", ["ls-files", "--cached", "--others", "--exclude-standard", "-z"],
    {cwd: root, encoding: "utf8", maxBuffer: 8 * 1024 * 1024}).split("\0").filter(Boolean);
  try {
    console.log("Checked " + checkNotices(files, process.argv[2] === "--write") + " source and licence entries.");
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
