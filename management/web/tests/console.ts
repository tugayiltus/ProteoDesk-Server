import { createHmac } from "node:crypto";

import AxeBuilder from "@axe-core/playwright";
import { test as base, expect, type APIRequestContext, type Page } from "@playwright/test";

export { expect };
export const ADMIN = { username: "root", password: "synthetic root password" };

/** Fails a test when the browser reports a script error or something the security policy blocked, or asks another computer. */
export const test = base.extend<{ problems: string[] }>({
  problems: [
    async ({ page }, use) => {
      const problems: string[] = [];
      page.on("pageerror", (error) => problems.push(error.message));
      page.on("console", (message) => {
        // Refused requests are part of the tests and are logged by the browser itself.
        if (message.type() === "error" && !message.text().startsWith("Failed to load resource")) {
          problems.push(message.text());
        }
      });
      page.on("request", (request) => {
        // Everything has to work without internet. The test provider for signing in also runs on localhost.
        const { protocol, hostname } = new URL(request.url());
        if (protocol.startsWith("http") && hostname !== "localhost") problems.push(`Request to ${request.url()}`);
      });
      await use(problems);
      expect(problems).toEqual([]);
    },
    { auto: true },
  ],
});

export async function expectAccessible(page: Page) {
  const { violations } = await new AxeBuilder({ page }).analyze();
  expect(violations.map(({ id, nodes }) => ({ id, targets: nodes.map((node) => node.target) }))).toEqual([]);
}

export async function signIn(page: Page, { username, password }: { username: string; password: string }) {
  await page.goto("/sign-in/");
  await page.getByLabel("User name").fill(username);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
}

export const PASSWORD = "synthetic user password";

/** Creates an account and signs in with it as a native client, which registers the device `<name>-pc`. Returns its token. */
export async function addClient(request: APIRequestContext, username: string) {
  const reply = await request.post("/admin/v1/session", { data: ADMIN });
  const session = (await reply.json()) as { csrf_token: string };
  const headers = { "X-CSRF-Token": session.csrf_token };
  const created = await request.post("/admin/v1/users", { headers, data: { username, password: PASSWORD } });
  expect(created.status()).toBe(201);
  const login = { username, password: PASSWORD, id: `${username}-pc`, uuid: username, type: "account" };
  const signedIn = await request.post("/api/login", { data: login });
  expect(signedIn.status()).toBe(200);
  return ((await signedIn.json()) as { access_token: string }).access_token;
}

export const open = (page: Page, name: string) => page.getByRole("button", { name: `Open: ${name}` }).click();
/** Opens a page from the menu. The old page stays on screen, with similar fields, until the new one is ready. */
export async function goTo(page: Page, name: string) {
  const link = page.getByRole("navigation", { name: "Main" }).getByRole("link", { name, exact: true });
  await link.click();
  await expect(link).toHaveAttribute("aria-current", "page");
}

const BASE32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const STEP_SECONDS = 30;

/** The code of an authenticator app (RFC 6238), now or some steps later. A code works only once. */
export function appCode(key: string, later = 0) {
  const bits = [...key].map((letter) => BASE32.indexOf(letter).toString(2).padStart(5, "0")).join("");
  const bytes = (bits.match(/.{8}/g) ?? []).map((byte) => parseInt(byte, 2));
  const step = Buffer.alloc(8);
  step.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 1000 / STEP_SECONDS) + later));
  const tag = createHmac("sha1", Buffer.from(bytes)).update(step).digest();
  const offset = (tag.at(-1) ?? 0) & 15;
  return String((tag.readUInt32BE(offset) & 0x7fffffff) % 1_000_000).padStart(6, "0");
}

/** Sets up a second factor on the page My account. An account of a provider has no password. Returns the key of the app and the recovery codes. */
export async function setUpFactor(page: Page, password?: string) {
  await page.getByRole("button", { name: "Set up" }).click();
  if (password !== undefined) {
    await page.getByLabel("Password").fill(password);
  }
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("img", { name: "QR code for the authenticator app" })).toBeVisible();
  const key = await page.getByLabel("Key").inputValue();
  await page.getByLabel("Code").fill(appCode(key));
  await page.getByRole("button", { name: "Turn on" }).click();
  const list = page.getByRole("dialog", { name: "Recovery codes" }).getByRole("listitem");
  await expect(list).toHaveCount(10);
  const codes = await list.allTextContents();
  await page.keyboard.press("Escape");
  return { key, codes };
}

export async function enterCode(page: Page, code: string) {
  await expect(page.getByLabel("Code")).toBeFocused();
  await page.getByLabel("Code").fill(code);
  await page.getByRole("button", { name: "Continue" }).click();
}
