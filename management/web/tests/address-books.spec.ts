import type { APIRequestContext } from "@playwright/test";

import { ADMIN, PASSWORD, addClient, expect, expectAccessible, goTo, open, signIn, test } from "./console";

/** The shared books that a native client of this account sees, as `[name, rule]`. */
async function clientBooks(request: APIRequestContext, username: string) {
  const login = await request.post("/api/login", { data: { username, password: PASSWORD } });
  const { access_token } = (await login.json()) as { access_token: string };
  const headers = { Authorization: `Bearer ${access_token}` };
  const reply = await request.post("/api/ab/shared/profiles?current=1&pageSize=100", { headers });
  const { data } = (await reply.json()) as { data: { name: string; rule: number }[] };
  return data.map(({ name, rule }) => [name, rule]);
}

test("a book is shared, handed to a manager and deleted", async ({ page, browser, request }, {
  project,
  repeatEachIndex,
}) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const [dan, eve, book, renamed] = [`gil-${suffix}`, `hana-${suffix}`, `Servers-${suffix}`, `Racks-${suffix}`];
  await addClient(request, dan);
  await addClient(request, eve);
  await signIn(page, ADMIN);
  await goTo(page, "Address books");
  await page.getByLabel("New address book name").fill(book);
  await page.getByRole("button", { name: "Add address book" }).click();
  await open(page, book);
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("User name to share with").fill(dan);
  await dialog.getByRole("button", { name: "Share with account" }).click();
  const access = dialog.getByRole("combobox", { name: `Access of ${dan}` });
  await expect(access).toHaveValue("read");
  expect(await clientBooks(request, dan)).toEqual([[book, 1]]);
  await access.selectOption("Full control");
  await expect(access).toBeEnabled();
  await expect(access).toHaveValue("full");
  await expectAccessible(page);

  const other = await (await browser.newContext()).newPage();
  await signIn(other, { username: dan, password: PASSWORD });
  await expect(other.getByRole("heading", { name: "Shared address books" })).toBeVisible();
  await expect(other.getByRole("navigation", { name: "Main" }).getByRole("link")).toHaveText([
    "Address books",
    "My account",
  ]);
  await expect(other.getByLabel("New address book name")).toHaveCount(0);
  await open(other, book);
  const own = other.getByRole("dialog");
  await expect(own.getByRole("button", { name: "Change owner" })).toHaveCount(0);
  await expect(own.getByRole("button", { name: "Delete address book" })).toHaveCount(0);
  await own.getByLabel("User name to share with").fill(eve);
  await own.getByRole("button", { name: "Share with account" }).click();
  await expect(own.getByRole("alert")).toBeVisible();
  await own.getByLabel("Address book name", { exact: true }).fill(renamed);
  await own.getByRole("button", { name: "Rename" }).click();
  await expect(own.getByRole("heading", { name: renamed })).toBeVisible();
  await expectAccessible(other);
  await other.close();
  expect(await clientBooks(request, eve)).toEqual([]);

  await dialog.getByRole("button", { name: `Remove share: ${dan}` }).click();
  await expect(access).toHaveCount(0);
  expect(await clientBooks(request, dan)).toEqual([]);
  await dialog.getByRole("button", { name: "Delete address book" }).click();
  await expect(dialog.getByRole("button", { name: "Keep address book" })).toBeFocused();
  await dialog.getByRole("button", { name: `Delete ${renamed}` }).click();
  await expect(page.getByRole("row").filter({ hasText: renamed })).toHaveCount(0);
});

test("a book is shared with a user group and with everyone", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const [fay, group, book] = [`ivo-${suffix}`, `Readers-${suffix}`, `Office-${suffix}`];
  await addClient(request, fay);
  await signIn(page, ADMIN);
  await goTo(page, "User groups");
  await page.getByLabel("New group name").fill(group);
  await page.getByRole("button", { name: "Add group" }).click();
  await expect(page.getByRole("row").filter({ hasText: group })).toBeVisible();
  await goTo(page, "Address books");
  await page.getByLabel("New address book name").fill(book);
  await page.getByRole("button", { name: "Add address book" }).click();
  await open(page, book);
  const dialog = page.getByRole("dialog");
  const send = dialog.getByRole("button", { name: "Share with group" });
  await expect(send).toBeDisabled();
  await dialog.getByLabel("Group to share with").selectOption(group);
  await send.click();
  await expect(dialog.getByRole("combobox", { name: `Access of the group ${group}` })).toHaveValue("read");
  expect(await clientBooks(request, fay)).toEqual([]);
  await dialog.getByLabel("Group to share with").selectOption("Everyone");
  await send.click();
  await expect(dialog.getByRole("combobox", { name: "Access of Everyone" })).toHaveValue("read");
  expect(await clientBooks(request, fay)).toContainEqual([book, 1]);
  await dialog.getByRole("button", { name: "Remove share: Everyone" }).click();
  await expect(dialog.getByRole("combobox", { name: "Access of Everyone" })).toHaveCount(0);
});

test("a manager does not see names outside the own groups", async ({ page, browser, request }, {
  project,
  repeatEachIndex,
}) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const [manager, hidden, book] = [`manager-${suffix}`, `hidden-${suffix}`, `Vault-${suffix}`];
  await addClient(request, manager);
  await addClient(request, hidden);
  await signIn(page, ADMIN);
  await goTo(page, "Address books");
  await page.getByLabel("New address book name").fill(book);
  await page.getByRole("button", { name: "Add address book" }).click();
  await expect(page.getByRole("row").filter({ hasText: book })).toContainText(ADMIN.username);
  await open(page, book);
  const dialog = page.getByRole("dialog");
  for (const name of [manager, hidden]) {
    await dialog.getByLabel("User name to share with").fill(name);
    await dialog.getByRole("button", { name: "Share with account" }).click();
    await expect(dialog.getByRole("combobox", { name: `Access of ${name}` })).toHaveValue("read");
  }
  await expect(dialog.getByText("that you may not see")).toHaveCount(0);
  const access = dialog.getByRole("combobox", { name: `Access of ${manager}` });
  await access.selectOption("Full control");
  await expect(access).toBeEnabled();
  await expect(access).toHaveValue("full");

  const other = await (await browser.newContext()).newPage();
  await signIn(other, { username: manager, password: PASSWORD });
  await expect(other.getByRole("row").filter({ hasText: book })).toContainText("Outside your groups");
  await open(other, book);
  const own = other.getByRole("dialog");
  await expect(own.getByRole("combobox", { name: `Access of ${manager}` })).toHaveValue("full");
  await expect(own.getByText("1 more share is with accounts or groups that you may not see.")).toBeVisible();
  await expect(own.getByRole("combobox", { name: `Access of ${hidden}` })).toHaveCount(0);
  await expectAccessible(other);
  await other.close();
});
