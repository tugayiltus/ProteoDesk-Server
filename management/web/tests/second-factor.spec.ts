import {
  ADMIN,
  PASSWORD,
  addClient,
  appCode,
  enterCode,
  expect,
  expectAccessible,
  setUpFactor,
  signIn,
  test,
} from "./console";

test("a person protects the own account with a second factor", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const username = `factor-${project.name}-${repeatEachIndex}`;
  await addClient(request, username);
  await signIn(page, { username, password: PASSWORD });
  await expect(page.getByRole("heading", { name: "My account" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link")).toHaveText(["My account"]);
  await expect(page.getByText("The second factor is off")).toBeVisible();
  await expectAccessible(page);

  await page.getByRole("button", { name: "Set up" }).click();
  await page.getByLabel("Password").fill("wrong");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("The password is wrong");
  await page.getByRole("button", { name: "Cancel" }).click();

  const { key, codes } = await setUpFactor(page, PASSWORD);
  await expect(page.getByText("The second factor is on. 10 recovery codes are left.")).toBeVisible();
  await expect(page.getByLabel("Key")).toBeHidden();
  await expectAccessible(page);

  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await signIn(page, { username, password: PASSWORD });
  await expect(page.getByRole("heading", { name: "Enter your code" })).toBeVisible();
  await expectAccessible(page);
  await enterCode(page, "wrong");
  await expect(page.getByRole("main").getByRole("alert")).toBeVisible();
  await page.getByLabel("Code").fill(appCode(key, 1));
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "My account" })).toBeVisible();

  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await signIn(page, { username, password: PASSWORD });
  await enterCode(page, codes[0] ?? "");
  await expect(page.getByText("The second factor is on. 9 recovery codes are left.")).toBeVisible();

  await page.getByRole("button", { name: "New recovery codes" }).click();
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Continue" }).click();
  const dialog = page.getByRole("dialog", { name: "Recovery codes" });
  await expect(dialog.getByRole("listitem")).toHaveCount(10);
  await expectAccessible(page);
  expect(await dialog.getByRole("listitem").allTextContents()).not.toContain(codes[1]);
  await page.keyboard.press("Escape");
  await expect(page.getByText("The second factor is on. 10 recovery codes are left.")).toBeVisible();

  await page.getByRole("button", { name: "Remove" }).click();
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByText("The second factor is off")).toBeVisible();
});

test("a person goes back from the code to the password", async ({ page, request }, { project, repeatEachIndex }) => {
  const username = `back-${project.name}-${repeatEachIndex}`;
  await addClient(request, username);
  await signIn(page, { username, password: PASSWORD });
  await setUpFactor(page, PASSWORD);
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await signIn(page, { username, password: PASSWORD });
  await page.getByRole("button", { name: "Start again" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await expect(page.getByLabel("Password")).toHaveValue("");
});

test("a person ends another own session", async ({ page, request }, { project, repeatEachIndex }) => {
  const username = `sessions-${project.name}-${repeatEachIndex}`;
  const token = await addClient(request, username);
  await signIn(page, { username, password: PASSWORD });
  const rows = page.getByRole("table", { name: "Sessions" }).locator("tbody").getByRole("row");
  await expect(rows).toHaveCount(2);
  await expect(rows.filter({ hasText: "Console" })).toContainText("This session");
  await rows.filter({ hasText: "Client" }).getByRole("button", { name: "End" }).click();
  await expect(rows).toHaveCount(1);
  const reply = await request.post("/api/currentUser", { headers: { Authorization: `Bearer ${token}` }, data: {} });
  expect(reply.status()).toBe(401);
});

test("an administrator resets the second factor of an account", async ({ page, browser, request }, {
  project,
  repeatEachIndex,
}) => {
  const username = `aaa-reset-${project.name}-${repeatEachIndex}`;
  await addClient(request, username);
  const other = await (await browser.newContext()).newPage();
  await signIn(other, { username, password: PASSWORD });
  await setUpFactor(other, PASSWORD);

  await signIn(page, ADMIN);
  const reset = page.getByRole("button", { name: `Reset second factor: ${username}` });
  await reset.click();
  await expect(reset).toBeHidden();
  await signIn(other, { username, password: PASSWORD });
  await expect(other.getByText("The second factor is off")).toBeVisible();
  await other.close();
});
