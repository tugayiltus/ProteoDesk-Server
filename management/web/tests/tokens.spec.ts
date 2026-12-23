import { ADMIN, expect, expectAccessible, goTo, signIn, test } from "./console";

test("a token is created, used by a machine and revoked", async ({ page, request }, { project, repeatEachIndex }) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const name = `Setup-${suffix}`;
  const enroll = async (id: string) => {
    const data = { id: `${id}-${suffix}`, uuid: `${id}-${suffix}`, pk: Buffer.alloc(32, 7).toString("base64") };
    const reply = await request.post("/api/devices/deploy", { data, headers: { Authorization: `Bearer ${secret}` } });
    return reply.text();
  };
  await signIn(page, ADMIN);
  await goTo(page, "API tokens");
  await page.getByRole("button", { name: "Add token" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Token name").fill(name);
  await dialog.getByRole("button", { name: "Create token" }).click();
  await expect(dialog.getByText("Choose what the token may do")).toBeVisible();
  await expectAccessible(page);
  await dialog.getByLabel("Enroll devices").check();
  await dialog.getByLabel("Valid for").selectOption("1 day");
  await dialog.getByRole("button", { name: "Create token" }).click();
  await expect(dialog.getByRole("heading", { name: "New token" })).toBeVisible();
  const secret = await dialog.getByLabel("Token", { exact: true }).inputValue();
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await page.content()).not.toContain(secret);

  const row = page.getByRole("row").filter({ hasText: name });
  await expect(row).toContainText("Enroll devices");
  await expect(row).toContainText("Never");
  await expect(row).toContainText("Active");
  expect(JSON.parse(await enroll("first"))).toEqual({ result: "OK" });

  await row.getByRole("button", { name: `Revoke: ${name}` }).click();
  await expect(row).toContainText("Revoked");
  await expect(row).not.toContainText("Never");
  await expect(row.getByRole("button")).toHaveCount(0);
  expect(await enroll("second")).toContain("expired or revoked");
  await expectAccessible(page);

  await goTo(page, "Devices");
  const device = (id: string) => page.getByRole("row").filter({ hasText: `${id}-${suffix}` });
  await expect(device("first").getByRole("cell", { name: "Yes" })).toBeVisible();
  await expect(device("second")).toHaveCount(0);
});
