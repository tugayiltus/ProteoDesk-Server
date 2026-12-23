import { defineConfig, devices } from "@playwright/test";

// tools/check-web.sh starts the service and the web server, and sets CONSOLE_URL and SETUP_CODE.
export default defineConfig({
  testDir: "tests",
  forbidOnly: true,
  reporter: "list",
  // Without animations: a check in the middle of a fade measures colours nobody reads.
  use: {
    contextOptions: { reducedMotion: "reduce" },
    baseURL: process.env.CONSOLE_URL,
    ignoreHTTPSErrors: true,
    trace: "off",
  },
  projects: [
    { name: "setup", testMatch: "setup.spec.ts", use: devices["Desktop Chrome"] },
    { name: "chromium", testIgnore: "setup.spec.ts", dependencies: ["setup"], use: devices["Desktop Chrome"] },
    { name: "webkit", testIgnore: "setup.spec.ts", dependencies: ["setup"], use: devices["Desktop Safari"] },
  ],
});
