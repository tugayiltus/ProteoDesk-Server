import type { Page } from "@playwright/test";

import { ADMIN, PASSWORD, addClient, expect, expectAccessible, goTo, open, signIn, test } from "./console";

async function addGroup(page: Page, name: string) {
  await page.getByLabel("New group name").fill(name);
  await page.getByRole("button", { name: "Add group" }).click();
  await expect(page.getByRole("row").filter({ hasText: name })).toBeVisible();
}

test("groups give a colleague a device and a group administrator a limited console", async ({
  page,
  browser,
  request,
}, { project, repeatEachIndex }) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const [ada, ben, team, lab] = ["ada", "ben", "Team", "Lab"].map((name) => `${name}-${suffix}`) as [
    string,
    string,
    string,
    string,
  ];
  await addClient(request, ada);
  await addClient(request, ben);
  await signIn(page, ADMIN);

  await goTo(page, "User groups");
  await addGroup(page, team);
  await open(page, team);
  const dialog = page.getByRole("dialog");
  const newMember = dialog.getByLabel("User name of the new member");
  await newMember.fill("nobody");
  await dialog.getByRole("button", { name: "Add member" }).click();
  await expect(dialog.getByRole("alert")).toHaveText("There is no account with this user name");
  for (const username of [ada, ben]) {
    await newMember.fill(username);
    await dialog.getByRole("button", { name: "Add member" }).click();
    await expect(dialog.getByRole("listitem").filter({ hasText: username })).toBeVisible();
  }
  await dialog.getByLabel("User name of the new group administrator").fill(ada);
  await dialog.getByRole("button", { name: "Add group administrator" }).click();
  const rights = dialog.getByRole("group", { name: ada });
  await expect(rights.getByRole("checkbox", { name: "See members" })).toBeChecked();
  await rights.getByRole("checkbox", { name: "Assign devices" }).click();
  await expect(rights.getByRole("checkbox", { name: "Assign devices" })).toBeChecked();
  await expectAccessible(page);
  await page.keyboard.press("Escape");

  await goTo(page, "Device groups");
  await addGroup(page, lab);
  await open(page, lab);
  await dialog.getByRole("checkbox", { name: team }).click();
  await expect(dialog.getByRole("checkbox", { name: team })).toBeChecked();
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("row").filter({ hasText: lab })).toContainText(team);
  await expectAccessible(page);

  const other = await (await browser.newContext()).newPage();
  await signIn(other, { username: ada, password: PASSWORD });
  await expect(other.getByRole("row").filter({ hasText: ben })).toBeVisible();
  await expect(other.getByRole("row").filter({ hasText: ADMIN.username })).toHaveCount(0);
  await expect(other.getByRole("button", { name: "Add account" })).toHaveCount(0);
  await expect(other.getByRole("button", { name: /^Disable/ })).toHaveCount(0);
  await goTo(other, "Devices");
  await expect(other.getByRole("button", { name: /^Change owner/ })).toHaveCount(0);
  const choice = other.getByRole("combobox", { name: `Device group: ${ben}-pc` });
  await choice.selectOption(lab);
  await expect(choice.getByRole("option", { name: lab })).toHaveJSProperty("selected", true);
  await expectAccessible(other);
  await goTo(other, "Device groups");
  await expect(other.getByRole("row").filter({ hasText: lab })).toContainText("1");
  await expect(other.getByLabel("New group name")).toHaveCount(0);
  await other.close();

  await open(page, lab);
  await dialog.getByRole("button", { name: "Delete group" }).click();
  await expect(dialog.getByRole("button", { name: "Keep group" })).toBeFocused();
  await expectAccessible(page);
  await dialog.getByRole("button", { name: `Delete ${lab}` }).click();
  await expect(page.getByRole("row").filter({ hasText: lab })).toHaveCount(0);
});

test("an administrator who only assigns devices starts on the devices page", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const username = `cem-${project.name}-${repeatEachIndex}`;
  await addClient(request, username);
  await signIn(page, ADMIN);
  await goTo(page, "User groups");
  await addGroup(page, `Sales-${username}`);
  await open(page, `Sales-${username}`);
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("User name of the new group administrator").fill(username);
  await dialog.getByRole("button", { name: "Add group administrator" }).click();
  await dialog.getByRole("checkbox", { name: "Assign devices" }).click();
  await expect(dialog.getByRole("checkbox", { name: "Assign devices" })).toBeChecked();
  await dialog.getByRole("checkbox", { name: "See members" }).click();
  await expect(dialog.getByRole("checkbox", { name: "See members" })).not.toBeChecked();
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();

  await signIn(page, { username, password: PASSWORD });
  await expect(page.getByRole("heading", { name: "Devices", exact: true })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link")).toHaveText([
    "Devices",
    "Device groups",
    "Updates",
    "Version history",
    "Connections",
    "File transfers",
    "Alarms",
    "My account",
  ]);
  await expect(page.getByText("Page 1 of 1, 0 devices")).toBeVisible();
});

test("the owner of a device is changed by a global administrator", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const [from, to] = ["dan", "eve"].map((name) => `${name}-${project.name}-${repeatEachIndex}`) as [string, string];
  await addClient(request, from);
  await addClient(request, to);
  await signIn(page, ADMIN);
  await goTo(page, "Devices");
  await page.getByRole("button", { name: `Change owner: ${from}-pc` }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("User name of the new owner").fill(to);
  await expectAccessible(page);
  await dialog.getByRole("button", { name: "Change owner" }).click();
  await expect(dialog.getByText(`${to} is the owner now`)).toBeVisible();
});

test("a slow reload of the members does not clear the next user name", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const username = `fay-${project.name}-${repeatEachIndex}`;
  await addClient(request, username);
  await signIn(page, ADMIN);
  await goTo(page, "User groups");
  await addGroup(page, `Night-${username}`);
  await open(page, `Night-${username}`);
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText("Page 1 of 1, 0 members")).toBeVisible();
  let release = () => {};
  const released = new Promise<void>((resolve) => (release = resolve));
  await page.route("**/members?*", async (route) => {
    await released;
    await route.continue();
  });
  const newMember = dialog.getByLabel("User name of the new member");
  await newMember.fill(username);
  const reload = page.waitForRequest("**/members?*");
  await dialog.getByRole("button", { name: "Add member" }).click();
  await reload;
  await newMember.fill("next");
  release();
  await expect(dialog.getByRole("listitem").filter({ hasText: username })).toBeVisible();
  await expect(newMember).toHaveValue("next");
});

test("a group added while the list is still loading appears in the list", async ({ page }, {
  project,
  repeatEachIndex,
}) => {
  const name = `Early-${project.name}-${repeatEachIndex}`;
  await signIn(page, ADMIN);
  await expect(page.getByRole("heading", { name: "Accounts" })).toBeVisible();
  let release = () => {};
  const added = new Promise<void>((resolve) => (release = resolve));
  // The first answer is from before the group exists and arrives after it was added.
  await page.route(
    "**/admin/v1/user-groups?*",
    async (route) => {
      const response = await route.fetch();
      await added;
      // The console may have given up on this request by now.
      await route.fulfill({ response }).catch(() => {});
    },
    { times: 1 },
  );
  await goTo(page, "User groups");
  await page.getByLabel("New group name").fill(name);
  const created = page.waitForResponse((response) => response.request().method() === "POST");
  await page.getByRole("button", { name: "Add group" }).click();
  await created;
  await expect(page.getByLabel("New group name")).toHaveValue("");
  release();
  await expect(page.getByRole("cell", { name, exact: true })).toBeVisible();
});
