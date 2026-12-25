import { readFileSync } from "node:fs";

import { ADMIN, PASSWORD, addClient, enterCode, expect, expectAccessible, goTo, signIn, test } from "./console";

const ADDRESS = "mail-user@example.com";
// The folder of the test mail server: see tools/with-service.sh.
const mailbox = (file: string) => readFileSync(`${process.env.MAILBOX}/${file}`, "utf8");
const sentCode = () => /^\d{6}\r?$/m.exec(mailbox(ADDRESS))?.[0].trim() ?? "";

test("an administrator sets up email, and a person signs in with a code from it", async ({
  page,
  browser,
  request,
}) => {
  await addClient(request, "mail-user");
  const own = await (await browser.newContext()).newPage();
  await signIn(own, { username: "mail-user", password: PASSWORD });
  await expect(own.getByText("The service cannot send email yet")).toBeVisible();
  await expect(own.getByRole("button", { name: "Add address" })).toBeHidden();

  await signIn(page, ADMIN);
  await goTo(page, "Email");
  await expect(page.getByText("Email is not set up")).toBeVisible();
  await expectAccessible(page);
  await page.getByLabel("Mail server").fill("localhost");
  await page.getByLabel("Port").fill("1");
  await page.getByLabel("User name").fill("mailer");
  await page.getByLabel("Password").fill("synthetic mail password");
  await page.getByLabel("Sender").fill("desk@example.com");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("The settings are saved")).toBeVisible();
  await expect(page.getByLabel("Password")).toHaveValue("");

  await page.getByLabel("Send a test message to").fill("root@example.com");
  await page.getByRole("button", { name: "Send" }).click();
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("The mail server cannot be reached");

  // The saved password never goes to another server, so it is asked for again.
  await page.getByLabel("Port").fill(mailbox("port"));
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Enter the password again")).toBeVisible();
  await page.getByLabel("Password").fill("synthetic mail password");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("The settings are saved")).toBeVisible();
  await page.getByRole("button", { name: "Send" }).click();
  await expect(page.getByText("The message was sent to root@example.com")).toBeVisible();
  expect(mailbox("root@example.com")).toContain("Subject: Test message from ProteoDesk");
  await expectAccessible(page);
  await page.reload();
  await expect(page.getByLabel("Mail server")).toHaveValue("localhost");
  await expect(page.getByLabel("User name")).toHaveValue("mailer");
  await expect(page.getByLabel("Password")).toHaveValue("");

  await own.reload();
  await own.getByRole("button", { name: "Add address" }).click();
  await own.getByLabel("Email address").fill(ADDRESS);
  await own.getByLabel("Password").fill("wrong");
  await own.getByRole("button", { name: "Send code" }).click();
  await expect(own.getByRole("main").getByRole("alert")).toHaveText("The password is wrong");
  await own.getByLabel("Password").fill(PASSWORD);
  await own.getByRole("button", { name: "Send code" }).click();
  await expect(own.getByText(`A code was sent to ${ADDRESS}`)).toBeVisible();
  await expectAccessible(own);
  await own.getByLabel("Code").fill(sentCode());
  await own.getByRole("button", { name: "Confirm" }).click();
  await expect(own.getByText(`The second factor is on. Codes go to ${ADDRESS}.`)).toBeVisible();
  await expectAccessible(own);

  await own.getByRole("button", { name: "Sign out" }).click();
  await expect(own.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await signIn(own, { username: "mail-user", password: PASSWORD });
  await expect(own.getByText("Enter the code that was sent to your email address")).toBeVisible();
  await enterCode(own, sentCode());
  await expect(own.getByRole("heading", { name: "My account" })).toBeVisible();

  await own.getByRole("button", { name: "Remove address" }).click();
  await own.getByLabel("Password").fill(PASSWORD);
  await own.getByRole("button", { name: "Continue" }).click();
  await expect(own.getByText("The second factor is off")).toBeVisible();
  await own.close();
});
