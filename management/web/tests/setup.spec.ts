import { ADMIN, expect, expectAccessible, test } from "./console";

test("the setup code creates the first administrator once", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Create the first administrator" })).toBeVisible();
  await expectAccessible(page);

  const submit = page.getByRole("button", { name: "Create administrator" });
  await page.getByLabel("Setup code").fill("wrong");
  await page.getByLabel("User name").fill(ADMIN.username);
  await page.getByLabel("Password", { exact: true }).fill(ADMIN.password);
  await page.getByLabel("Repeat password").fill("something else");
  await submit.click();
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("The passwords are different");
  await expect(page.getByLabel("Repeat password")).toBeFocused();

  await page.getByLabel("Repeat password").fill(ADMIN.password);
  await submit.click();
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("The code is wrong, expired or already used");

  await page.getByLabel("Setup code").fill(process.env.SETUP_CODE ?? "");
  await submit.click();
  await expect(page.getByRole("heading", { name: "Accounts" })).toBeVisible();

  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
});
