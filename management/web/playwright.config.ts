import { defineConfig, devices } from "@playwright/test";

const ALONE = [
  "setup.spec.ts",
  "mail.spec.ts",
  "openid.spec.ts",
  "directory.spec.ts",
  "saved-passwords.spec.ts",
  "sign-in-rules.spec.ts",
];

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
    { name: "chromium", testIgnore: ALONE, dependencies: ["setup"], use: devices["Desktop Chrome"] },
    { name: "webkit", testIgnore: ALONE, dependencies: ["setup"], use: devices["Desktop Safari"] },
    // Turns on email for the whole service.
    {
      name: "mail",
      testMatch: "mail.spec.ts",
      dependencies: ["chromium", "webkit"],
      use: devices["Desktop Chrome"],
    },
    // Adds a provider to the sign-in page.
    {
      name: "openid",
      testMatch: "openid.spec.ts",
      dependencies: ["mail"],
      use: devices["Desktop Chrome"],
    },
    // Adds a directory, which the sign-in page asks for every name without a local account.
    {
      name: "directory",
      testMatch: "directory.spec.ts",
      dependencies: ["openid"],
      use: devices["Desktop Chrome"],
    },
    // Allows saved passwords for the whole service.
    {
      name: "saved-passwords",
      testMatch: "saved-passwords.spec.ts",
      dependencies: ["directory"],
      use: devices["Desktop Chrome"],
    },
    // Changes the rules for every account, so nothing else may run at the same time.
    {
      name: "sign-in-rules",
      testMatch: "sign-in-rules.spec.ts",
      dependencies: ["saved-passwords"],
      use: devices["Desktop Chrome"],
    },
  ],
});
