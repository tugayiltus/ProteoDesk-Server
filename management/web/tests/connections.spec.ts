import type { APIRequestContext } from "@playwright/test";

import { ADMIN, addClient, expect, expectAccessible, goTo, open, signIn, test } from "./console";

/** Asks what hbbs asks. The question goes to the service itself, because the proxy does not forward it. */
async function connect(request: APIRequestContext, token: string, target: string, connection_type: string) {
  const reply = await request.post(`${process.env.API_URL}/internal/v1/admission`, {
    headers: { Authorization: `Bearer ${process.env.PROTEODESK_SERVICE_SECRET}` },
    data: { target, token, request: "punch_hole", connection_type, transport: "tcp", address: "198.51.100.7" },
  });
  expect(reply.status()).toBe(200);
  return (await reply.json()) as { decision: string; control_permissions?: number; audit_ref?: string };
}

test("a control role opens a device, a disabled device stays closed and the log shows both", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const [jan, kim, team, lab, role] = ["jan", "kim", "Desk", "Shop", "Helper"].map((name) => `${name}-${suffix}`) as [
    string,
    string,
    string,
    string,
    string,
  ];
  const token = await addClient(request, jan);
  await addClient(request, kim);
  const device = `${kim}-pc`;
  await signIn(page, ADMIN);
  const dialog = page.getByRole("dialog");

  await goTo(page, "User groups");
  await page.getByLabel("New group name").fill(team);
  await page.getByRole("button", { name: "Add group" }).click();
  await open(page, team);
  await dialog.getByLabel("User name of the new member").fill(jan);
  await dialog.getByRole("button", { name: "Add member" }).click();
  await expect(dialog.getByRole("listitem").filter({ hasText: jan })).toBeVisible();
  await page.keyboard.press("Escape");

  await goTo(page, "Control roles");
  await page.getByLabel("New role name").fill(role);
  await page.getByRole("button", { name: "Add role" }).click();
  const roleRow = page.getByRole("row").filter({ hasText: role });
  await expect(roleRow).toContainText("Only watch");
  await open(page, role);
  await dialog.getByRole("checkbox", { name: "Keyboard and mouse" }).click();
  await expect(dialog.getByRole("checkbox", { name: "Keyboard and mouse" })).toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: "Files" })).not.toBeChecked();
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await expect(roleRow).toContainText("Keyboard and mouse");
  await expectAccessible(page);

  await goTo(page, "Device groups");
  await page.getByLabel("New group name").fill(lab);
  await page.getByRole("button", { name: "Add group" }).click();
  await open(page, lab);
  await dialog.getByRole("checkbox", { name: team }).click();
  const choice = dialog.getByRole("combobox", { name: `Control role of ${team}` });
  await expect(choice.getByRole("option", { name: "None, see only" })).toHaveJSProperty("selected", true);
  await page.keyboard.press("Escape");
  await goTo(page, "Devices");
  const group = page.getByRole("combobox", { name: `Device group: ${device}` });
  await group.selectOption(lab);
  await expect(group.getByRole("option", { name: lab })).toHaveJSProperty("selected", true);
  expect((await connect(request, token, device, "desktop")).decision).toBe("deny");

  await goTo(page, "Device groups");
  await open(page, lab);
  await choice.selectOption(role);
  await expect(choice.getByRole("option", { name: role })).toHaveJSProperty("selected", true);
  await expect(choice).toBeEnabled();
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  const allowed = await connect(request, token, device, "desktop");
  expect(allowed.decision).toBe("allow");
  // The first action is the keyboard, which the role allows. The fourth is files, which it does not.
  expect((allowed.control_permissions ?? 0) & 0b11).toBe(0);
  expect(((allowed.control_permissions ?? 0) >> 6) & 0b11).toBe(1);
  const report = { id: device, uuid: kim, conn_id: 1, session_id: 1, nonce: "n" };
  for (const event of [
    { action: "new", conn_audit_ref: allowed.audit_ref },
    { peer: [`${jan}-pc`, jan], type: 0 },
  ]) {
    expect((await request.post("/api/audit/conn", { data: { ...report, ...event } })).status()).toBe(200);
  }

  await goTo(page, "Control roles");
  await open(page, role);
  await dialog.getByRole("button", { name: "Delete role" }).click();
  await dialog.getByRole("button", { name: /^Delete/ }).click();
  await expect(dialog.getByRole("alert")).toHaveText("A device group still uses this role");
  await page.keyboard.press("Escape");

  await goTo(page, "Devices");
  await page.getByRole("button", { name: `Disable: ${device}` }).click();
  await expect(page.getByRole("button", { name: `Enable: ${device}` })).toBeEnabled();
  await expectAccessible(page);
  expect((await connect(request, token, device, "desktop")).decision).toBe("deny");

  await goTo(page, "Connections");
  const records = page.getByRole("row").filter({ hasText: device });
  await expect(records).toHaveCount(3);
  await expect(records.nth(0)).toContainText("Device disabled");
  await expect(records.nth(1)).toContainText(`Control role: ${role}`);
  await expect(records.nth(1)).toContainText("Started");
  await expect(records.nth(2)).toContainText("No control role");
  await expectAccessible(page);
});

test("the proxy does not forward the internal API", async ({ request }) => {
  const reply = await request.post("/internal/v1/admission", {
    headers: { Authorization: `Bearer ${process.env.PROTEODESK_SERVICE_SECRET}` },
    data: {},
  });
  expect([404, 405]).toContain(reply.status());
});
