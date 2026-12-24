import type { Page } from "@playwright/test";

import { ADMIN, expect, expectAccessible, signIn, test } from "./console";

const PASSWORD = "synthetic user password";

/** Reads the code from the dialog, which takes the focus, and closes it with the keyboard. */
async function readCode(page: Page) {
  const field = page.getByRole("textbox", { name: "Code", exact: true });
  await expect(field).toBeFocused();
  const code = await field.inputValue();
  await page.keyboard.press("Escape");
  await expect(field).toBeHidden();
  return code;
}

test("a wrong password is refused and pages need a session", async ({ page }) => {
  await page.goto("/users/");
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await expectAccessible(page);
  await signIn(page, { ...ADMIN, password: "wrong" });
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("The user name or password is wrong");
});

test("the web server protects its answers", async ({ page, problems }) => {
  const response = await page.goto("/sign-in/");
  const headers = response?.headers() ?? {};
  expect(headers["strict-transport-security"]).toBe("max-age=31536000");
  expect(headers["content-security-policy"]).toBe("frame-ancestors 'none'");
  expect(headers["x-content-type-options"]).toBe("nosniff");
  // The policy inside the page blocks a script that was not there at build time.
  const ran = await page.evaluate(() => {
    const script = document.createElement("script");
    script.textContent = "document.title = 'injected'";
    document.head.append(script);
    return document.title === "injected";
  });
  expect(ran).toBe(false);
  expect(problems.splice(0)).toEqual([expect.stringContaining("Content Security Policy")]);
});

test("an administrator invites, disables and enables an account", async ({ page, browser }, {
  project,
  repeatEachIndex,
}) => {
  const username = `alice-${project.name}-${repeatEachIndex}`;
  await signIn(page, ADMIN);
  await page.getByRole("button", { name: "Add account" }).click();
  await expectAccessible(page);
  await page.getByLabel("User name").fill(username);
  await page.getByRole("button", { name: "Create invite" }).click();
  const code = await readCode(page);
  const row = page.getByRole("row").filter({ hasText: username });
  await expect(row).toContainText("Invited");
  await expectAccessible(page);

  const other = await (await browser.newContext()).newPage();
  await other.goto("/sign-in/");
  await other.getByRole("link", { name: "I have an invite code" }).click();
  await expect(other.getByRole("heading", { name: "Accept your invite" })).toBeVisible();
  await expectAccessible(other);
  await other.getByLabel("Invite code").fill(code);
  await other.getByRole("button", { name: "Continue" }).click();
  await other.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await other.getByLabel("Repeat password").fill(PASSWORD);
  await other.getByRole("button", { name: "Set password" }).click();
  await expect(other.getByRole("heading", { name: "Your password is set" })).toBeVisible();
  await signIn(other, { username, password: PASSWORD });
  await expect(other.getByRole("heading", { name: "My account" })).toBeVisible();
  await other.close();

  await page.reload();
  await expect(row).toContainText("Active");
  await page.getByRole("button", { name: `Disable: ${username}` }).click();
  await expect(row).toContainText("Disabled");
  await page.getByRole("button", { name: `Enable: ${username}` }).click();
  await expect(row).toContainText("Active");
});

test("an administrator whose sessions are ended has to sign in again", async ({ page, browser }, {
  project,
  repeatEachIndex,
}) => {
  const username = `admin-${project.name}-${repeatEachIndex}`;
  await signIn(page, ADMIN);
  await page.getByRole("button", { name: "Add account" }).click();
  await page.getByLabel("User name").fill(username);
  await page.getByLabel("Administrator").check();
  await page.getByRole("button", { name: "Create invite" }).click();
  await readCode(page);

  await page.getByRole("button", { name: `New invite code: ${username}` }).click();
  const code = await readCode(page);
  const other = await (await browser.newContext()).newPage();
  await other.goto("/invite/");
  await other.getByLabel("Invite code").fill(code);
  await other.getByRole("button", { name: "Continue" }).click();
  await other.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await other.getByLabel("Repeat password").fill(PASSWORD);
  await other.getByRole("button", { name: "Set password" }).click();
  await expect(other.getByRole("heading", { name: "Your password is set" })).toBeVisible();
  await signIn(other, { username, password: PASSWORD });
  await expect(other.getByRole("heading", { name: "Accounts" })).toBeVisible();

  // Without a session any more, the next action leads to the sign-in page.
  await page.reload();
  const ended = page.waitForResponse((response) => response.url().endsWith("/sessions"));
  await page.getByRole("button", { name: `End sessions: ${username}` }).click();
  expect((await ended).ok()).toBe(true);
  const disableSelf = other.getByRole("button", { name: `Disable: ${username}` });
  await disableSelf.click();
  await expect(other.getByRole("heading", { name: "Sign in" })).toBeVisible();

  // Disabling the own account works and ends the own session.
  await signIn(other, { username, password: PASSWORD });
  await disableSelf.click();
  await expect(other.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await signIn(other, { username, password: PASSWORD });
  await expect(other.getByRole("main").getByRole("alert")).toHaveText("The user name or password is wrong");
  await other.close();
});

test("the accounts page fits a narrow screen", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await signIn(page, ADMIN);
  await expect(page.getByRole("heading", { name: "Accounts" })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
});

test("the accounts page gives no number before the list has loaded", async ({ page }) => {
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  await page.route("**/admin/v1/users?*", async (route) => {
    await held;
    await route.continue();
  });
  await signIn(page, ADMIN);
  const count = page.getByRole("navigation", { name: "Pages" }).getByRole("status");
  await expect(count).toHaveText("Loading");
  release();
  await expect(count).toHaveText(/^Page 1 of \d+, [1-9]\d* accounts$/);
});
