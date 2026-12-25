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

// The test directory: tools/check-web.sh starts it with the people of directory.ldif.
const NAME = "Company directory";
const UNIT = "ou=company,dc=example,dc=test";
const DIRECTORY_PASSWORD = "synthetic-directory-password";
const ADA = { username: "directory-ada", password: DIRECTORY_PASSWORD };

test("an administrator adds the directory, and its groups give memberships", async ({ page, browser }) => {
  await signIn(page, ADMIN);
  await goTo(page, "User groups");
  await page.getByLabel("New group name").fill("Directory staff");
  await page.getByRole("button", { name: "Add group" }).click();
  await expect(page.getByRole("row", { name: "Directory staff" })).toContainText("0");
  await goTo(page, "Sign-in providers");
  await expect(page.getByText("There is no directory.")).toBeVisible();
  await page.getByRole("button", { name: "Add directory" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill(NAME);
  await dialog.getByLabel("Address").fill("ldaps://localhost:1");
  await dialog.getByLabel("Search account", { exact: true }).fill(`cn=service,${UNIT}`);
  await dialog.getByLabel("Password of the search account").fill("synthetic search password");
  await dialog.getByLabel("Base").fill(UNIT);
  await dialog.getByLabel("Filter for people").fill("(objectClass=inetOrgPerson)");
  await dialog.getByLabel("Attribute of the user name").fill("uid");
  await dialog.getByLabel("Attribute of the ID").selectOption("entryUUID");
  await dialog.getByLabel("Create an account at the first sign-in").check();
  await dialog.getByRole("button", { name: "Add group" }).click();
  await dialog.getByLabel("Group in the directory").fill(`cn=Support,${UNIT}`);
  await dialog.getByLabel("User group").selectOption("Directory staff");
  await expectAccessible(page);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("alert")).toContainText("cannot be reached");
  await dialog.getByLabel("Address").fill(process.env.DIRECTORY_URL ?? "");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText(process.env.DIRECTORY_URL ?? "")).toBeVisible();

  const own = await (await browser.newContext()).newPage();
  await signIn(own, ADA);
  await expect(own.getByRole("heading", { name: "My account" })).toBeVisible();

  await goTo(page, "User groups");
  await expect(page.getByRole("row", { name: "Directory staff" })).toContainText("1");
});

test("a person protects the account with the password of the directory", async ({ page }) => {
  await signIn(page, ADA);
  const { key } = await setUpFactor(page, DIRECTORY_PASSWORD);
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();

  await signIn(page, ADA);
  await expect(page.getByRole("heading", { name: "Enter your code" })).toBeVisible();
  await enterCode(page, appCode(key, 1));
  await expect(page.getByRole("heading", { name: "My account" })).toBeVisible();
});

test("an invitation moves an account from its password to the directory", async ({ page, browser, request }) => {
  await addClient(request, "directory-dora");
  await signIn(page, ADMIN);
  await page.getByRole("button", { name: `Invite to ${NAME}: directory-dora` }).click();
  const code = await page.getByRole("dialog", { name: "Invite code" }).getByLabel("Code").inputValue();
  await page.keyboard.press("Escape");

  const own = await (await browser.newContext()).newPage();
  await own.goto("/invite/");
  await own.getByLabel("Invite code").fill(code);
  await own.getByRole("button", { name: "Continue" }).click();
  await expect(own.getByText(`Enter your user name and password of ${NAME}`)).toBeVisible();
  await expectAccessible(own);
  await own.getByLabel("User name").fill("dora.at.the.company");
  await own.getByLabel("Password").fill("a wrong password");
  await own.getByRole("button", { name: "Accept" }).click();
  await expect(own.getByRole("alert").first()).toBeVisible();
  await own.getByLabel("Password").fill(DIRECTORY_PASSWORD);
  await own.getByRole("button", { name: "Accept" }).click();
  await expect(own.getByRole("heading", { name: "Your account is ready" })).toBeVisible();

  await signIn(own, { username: "directory-dora", password: PASSWORD });
  await expect(own.getByText("The user name or password is wrong")).toBeVisible();
  await signIn(own, { username: "dora.at.the.company", password: DIRECTORY_PASSWORD });
  await expect(own.getByText("directory-dora")).toBeVisible();
});
