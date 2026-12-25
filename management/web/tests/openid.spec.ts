import { readFileSync } from "node:fs";

import type { APIRequestContext, Page } from "@playwright/test";

import {
  ADMIN,
  PASSWORD,
  addClient,
  appCode,
  enterCode,
  expect,
  expectAccessible,
  goTo,
  setUpFactor,
  signIn,
  test,
} from "./console";

// The test provider: see tools/provider.py.
const ISSUER = `https://localhost:${readFileSync(`${process.env.MAILBOX}/provider-port`, "utf8")}`;
const NAME = "Company";
const DEVICE = { id: "123456789", uuid: "c3ludGhldGlj" };

/** Signs in at the test provider, where a name is enough. */
async function choose(page: Page, person: string, groups = "") {
  // The page before this one has a field "User name".
  await page.getByLabel("Name", { exact: true }).fill(person);
  await page.getByLabel("Groups").fill(groups);
  await page.getByRole("button", { name: "Continue" }).click();
}

async function enter(page: Page, person: string, groups?: string) {
  await page.goto("/sign-in/");
  await page.getByRole("button", { name: `Sign in with ${NAME}` }).click();
  await choose(page, person, groups);
}

/** What the stock client does: asks for a sign-in and opens the address in a browser. */
async function ask(request: APIRequestContext) {
  const deviceInfo = { os: "linux", type: "client", name: "reception-pc" };
  const reply = await request.post("/api/oidc/auth", { data: { op: NAME, ...DEVICE, deviceInfo } });
  expect(reply.status()).toBe(200);
  const { code, url } = (await reply.json()) as { code: string; url: string };
  const poll = async () =>
    (await (await request.get("/api/oidc/auth-query", { params: { code, ...DEVICE } })).json()) as {
      error?: string;
      access_token?: string;
    };
  return { url, poll };
}

test("an administrator adds a provider, and its groups give memberships", async ({ page, browser }) => {
  await signIn(page, ADMIN);
  await goTo(page, "User groups");
  await page.getByLabel("New group name").fill("Provider staff");
  await page.getByRole("button", { name: "Add group" }).click();
  await expect(page.getByRole("row", { name: "Provider staff" })).toContainText("0");
  await goTo(page, "Sign-in providers");
  await expect(page.getByText(`${process.env.CONSOLE_URL}/admin/v1/oidc/callback`)).toBeVisible();
  await expectAccessible(page);

  await page.getByRole("button", { name: "Add provider" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill(NAME);
  await dialog.getByLabel("Issuer").fill("https://localhost:1");
  await dialog.getByLabel("Client ID").fill("proteodesk");
  await dialog.getByLabel("Client secret").fill("synthetic client secret");
  await dialog.getByLabel("Create an account at the first sign-in").check();
  await dialog.getByRole("button", { name: "Add group" }).click();
  await dialog.getByLabel("Group at the provider").fill("staff");
  await dialog.getByLabel("User group").selectOption("Provider staff");
  await expectAccessible(page);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("alert")).toContainText("cannot be reached");
  await dialog.getByLabel("Issuer").fill(ISSUER);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("row", { name: NAME })).toContainText(ISSUER);

  const own = await (await browser.newContext()).newPage();
  await enter(own, "openid-ada", "staff other");
  await expect(own.getByRole("heading", { name: "My account" })).toBeVisible();

  await goTo(page, "User groups");
  await expect(page.getByRole("row", { name: "Provider staff" })).toContainText("1");
});

test("a person of the provider protects the account without a password", async ({ page }) => {
  await enter(page, "openid-ben");
  await expect(page.getByText("Only the provider protects this account")).toBeVisible();
  const { key } = await setUpFactor(page);
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();

  await enter(page, "openid-ben");
  await expect(page.getByRole("heading", { name: "Confirm your sign-in" })).toBeVisible();
  await enterCode(page, "000000");
  await expect(page.getByRole("alert")).toBeVisible();
  await page.getByLabel("Code").fill(appCode(key, 1));
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "My account" })).toBeVisible();
});

test("a change of the second factor needs a new sign-in at the provider", async ({ page }) => {
  await page.goto("/sign-in/");
  await page.getByRole("button", { name: `Sign in with ${NAME}` }).click();
  await page.getByLabel("Minutes since the sign-in").fill("60");
  await choose(page, "openid-eda");
  await page.getByRole("button", { name: "Set up" }).click();
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByText("Sign in again at your provider first")).toBeVisible();
  await expectAccessible(page);
  await page.getByRole("button", { name: `Sign in again with ${NAME}` }).click();
  await page.getByLabel("Minutes since the sign-in").fill("60");
  await choose(page, "openid-eda");
  await expect(page.getByRole("heading", { name: "My account" })).toBeVisible();
  await setUpFactor(page);
});

test("the app gets its session only after the confirmation", async ({ page, request }) => {
  const { url, poll } = await ask(request);
  await page.goto(url);
  await choose(page, "openid-cem");
  await expect(page.getByText("reception-pc")).toBeVisible();
  await expect(page.getByText(DEVICE.id)).toBeVisible();
  await expect(page.getByText("If someone sent you here, cancel")).toBeVisible();
  await expectAccessible(page);
  expect((await poll()).error).toContain("No authed oidc is found");
  await page.getByRole("button", { name: "Sign in this device" }).click();
  await expect(page.getByRole("heading", { name: "You are signed in" })).toBeVisible();
  expect((await poll()).access_token).toBeTruthy();

  const second = await ask(request);
  await page.goto(second.url);
  await choose(page, "openid-cem");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("heading", { name: "Nothing was signed in" })).toBeVisible();
  expect((await second.poll()).error).toContain("refused");
});

test("an invitation moves an account from its password to the provider", async ({ page, browser, request }) => {
  await addClient(request, "openid-dora");
  await signIn(page, ADMIN);
  await page.getByRole("button", { name: `Invite to ${NAME}: openid-dora` }).click();
  const code = await page.getByRole("dialog", { name: "Invite code" }).getByLabel("Code").inputValue();
  await page.keyboard.press("Escape");

  const own = await (await browser.newContext()).newPage();
  await own.goto("/invite/");
  await own.getByLabel("Invite code").fill(code);
  await own.getByRole("button", { name: "Continue" }).click();
  await expect(own.getByText(`This account will sign in with ${NAME}`)).toBeVisible();
  await own.getByRole("button", { name: `Continue to ${NAME}` }).click();
  await choose(own, "dora.at.the.company");
  await expect(own.getByText("Its password stops working")).toBeVisible();
  await expectAccessible(own);
  await own.getByRole("button", { name: "Use the provider" }).click();
  await expect(own.getByText("openid-dora")).toBeVisible();
  await own.getByRole("button", { name: "Sign out" }).click();
  await expect(own.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await signIn(own, { username: "openid-dora", password: PASSWORD });
  await expect(own.getByRole("alert")).toBeVisible();
});

test("the page explains a refused sign-in, and a deleted provider leaves the sign-in page", async ({
  page,
  browser,
}) => {
  await signIn(page, ADMIN);
  await goTo(page, "Sign-in providers");
  await page.getByRole("button", { name: `Open: ${NAME}` }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Create an account at the first sign-in").uncheck();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();

  const own = await (await browser.newContext()).newPage();
  await enter(own, "openid-stranger");
  await expect(own.getByText("There is no account for you yet")).toBeVisible();
  await expectAccessible(own);
  await own.getByRole("link", { name: "Back to the sign-in page" }).click();
  await expect(own.getByRole("button", { name: `Sign in with ${NAME}` })).toBeVisible();

  await page.getByRole("button", { name: `Open: ${NAME}` }).click();
  await dialog.getByRole("button", { name: "Delete provider" }).click();
  await dialog.getByRole("button", { name: `Delete ${NAME}` }).click();
  await expect(page.getByText("There are no providers")).toBeVisible();
  await own.reload();
  await expect(own.getByRole("button", { name: "Sign in", exact: true })).toBeVisible();
  await expect(own.getByRole("button", { name: `Sign in with ${NAME}` })).toBeHidden();
});
