import { createHash } from "node:crypto";
import { globSync, readFileSync } from "node:fs";
import type { NextConfig } from "next";

const API = process.env.PROTEODESK_API ?? "http://127.0.0.1:21114";

const SOURCES = ["{app,components,lib,scripts}/**/*.*", "next.config.ts", "*.{mjs,json}"];

// Next.js takes a random number for each build. This one comes from the source, so two builds of it are equal.
function buildNumber(): string {
  const hash = createHash("sha256");
  for (const file of SOURCES.flatMap((pattern) => globSync(pattern)).sort()) {
    hash.update(`${file}\0`).update(readFileSync(file)).update("\0");
  }
  return hash.digest("hex").slice(0, 20);
}

// The build is a set of static files. A web server in front of the API serves both on one origin.
// Only the development server forwards API calls itself.
const config: NextConfig =
  process.env.NODE_ENV === "development"
    ? { rewrites: () => Promise.resolve([{ source: "/admin/:path*", destination: `${API}/admin/:path*` }]) }
    : { output: "export", trailingSlash: true, generateBuildId: buildNumber };

export default config;
