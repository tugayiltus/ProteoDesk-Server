// Add a Content Security Policy to every exported page. Next.js writes inline scripts, so each page
// lists the hashes of its own ones and needs no 'unsafe-inline' for scripts.
import { createHash } from "node:crypto";
import { globSync, readFileSync, writeFileSync } from "node:fs";

for (const file of globSync("out/**/*.html")) {
  const html = readFileSync(file, "utf8");
  const scripts = [...html.matchAll(/<script(?![^>]*\ssrc=)[^>]*>([^]*?)<\/script>/g)].map((match) => match[1]);
  const hashes = scripts.map((script) => `'sha256-${createHash("sha256").update(script).digest("base64")}'`);
  const policy = [
    "default-src 'self'",
    `script-src 'self' ${[...new Set(hashes)].join(" ")}`,
    "style-src 'self' 'unsafe-inline'",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'self'",
  ].join("; ");
  if (!html.includes("<head>")) {
    throw new Error(`${file} has no <head>`);
  }
  writeFileSync(file, html.replace("<head>", `<head><meta http-equiv="Content-Security-Policy" content="${policy}"/>`));
}
