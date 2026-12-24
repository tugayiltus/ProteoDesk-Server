import { ADMIN, PASSWORD, addClient, expect, expectAccessible, goTo, setUpFactor, signIn, test } from "./console";

test("an administrator requires a second factor for everyone", async ({ page, browser, request }) => {
  await addClient(request, "rules");
  await signIn(page, ADMIN);
  const needed = page.getByLabel("Accounts that need a second factor");
  await expect(needed).toHaveValue("nobody");
  await needed.selectOption("everyone");
  await expect(page.getByRole("main").getByRole("alert")).toHaveText(
    "Set up your own second factor under My account first",
  );
  await expect(needed).toHaveValue("nobody");

  await goTo(page, "My account");
  await setUpFactor(page, ADMIN.password);
  await goTo(page, "Accounts");
  await needed.selectOption("everyone");
  await expect(needed).toHaveValue("everyone");
  await expectAccessible(page);

  const other = await (await browser.newContext()).newPage();
  await signIn(other, { username: "rules", password: PASSWORD });
  await expect(other.getByText("This account needs a second factor")).toBeVisible();
  await setUpFactor(other, PASSWORD);
  await expect(other.getByText("This account needs a second factor")).toBeHidden();
  await other.close();
});
