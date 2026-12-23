import AxeBuilder from "@axe-core/playwright";
import { test as base, expect, type APIRequestContext, type Page } from "@playwright/test";

export { expect };
export const ADMIN = { username: "root", password: "synthetic root password" };

/** Fails a test when the browser reports a script error or something the security policy blocked. */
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
  await page.getByRole("button", { name: "Sign in" }).click();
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
