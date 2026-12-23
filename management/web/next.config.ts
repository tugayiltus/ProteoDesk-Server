import type { NextConfig } from "next";

const API = process.env.PROTEODESK_API ?? "http://127.0.0.1:21114";

// The build is a set of static files. A web server in front of the API serves both on one origin.
// Only the development server forwards API calls itself.
const config: NextConfig =
  process.env.NODE_ENV === "development"
    ? { rewrites: () => Promise.resolve([{ source: "/admin/:path*", destination: `${API}/admin/:path*` }]) }
    : { output: "export", trailingSlash: true };

export default config;
