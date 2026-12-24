import { ADMIN, addClient, expect, expectAccessible, goTo, open, signIn, test } from "./console";

const EXPECTED = "1.5.5";

test("policies come from the device, its group or everywhere, and old versions are marked", async ({ page, request }, {
  project,
  repeatEachIndex,
}) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const user = `ula-${suffix}`;
  const device = `${user}-pc`;
  const desks = `Update desks ${suffix}`;
  await addClient(request, user);
  const report = async (version: string) => {
    const info = { id: device, uuid: user, hostname: "", os: "linux", version };
    expect((await request.post("/api/sysinfo", { data: info })).status()).toBe(200);
  };
  await report("1.5.4");
  await signIn(page, ADMIN);
  const dialog = page.getByRole("dialog");

  await goTo(page, "Updates");
  // Both browsers set the same values, because the installation has only one of each.
  await page.getByLabel("Expected version").fill(EXPECTED);
  await page.getByRole("button", { name: "Set version" }).click();
  await expect(page.getByText(`Devices below ${EXPECTED} are outdated.`)).toBeVisible();
  const everywhere = page.getByRole("region", { name: "Policy for all devices" });
  await everywhere.getByRole("combobox", { name: "Mode" }).selectOption("Manual");
  await everywhere.getByRole("button", { name: "Save policy" }).click();
  await expect(everywhere.getByRole("status")).toHaveText("Saved");
  await expectAccessible(page);

  await goTo(page, "Device groups");
  await page.getByLabel("New group name").fill(desks);
  await page.getByRole("button", { name: "Add group" }).click();
  await open(page, desks);
  const mode = dialog.getByRole("combobox", { name: "Mode" });
  await expect(mode.getByRole("option", { name: "None, the next level counts" })).toHaveJSProperty("selected", true);
  await mode.selectOption("In a time window");
  await dialog.getByRole("button", { name: "Save policy" }).click();
  await expect(dialog.getByRole("alert")).toContainText("different days");
  await dialog.getByRole("checkbox", { name: "Saturday" }).click();
  await dialog.getByLabel("From (UTC)").fill("22:00");
  await dialog.getByLabel("To (UTC)").fill("04:30");
  await dialog.getByRole("button", { name: "Save policy" }).click();
  await expect(dialog.getByRole("status")).toHaveText("Saved");
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await goTo(page, "Devices");
  const group = page.getByRole("combobox", { name: `Device group: ${device}` });
  await group.selectOption(desks);
  await expect(group.getByRole("option", { name: desks })).toHaveJSProperty("selected", true);

  await goTo(page, "Updates");
  await page.getByLabel("Device ID").fill(device);
  await page.getByRole("button", { name: "Filter" }).click();
  const devices = page.getByRole("region", { name: "Installed versions" });
  const row = devices.getByRole("row").filter({ hasText: device });
  await expect(row).toContainText("1.5.4");
  await expect(row).toContainText("Outdated");
  await expect(row).toContainText("In a time window, from its device group");

  await row.getByRole("button", { name: `Update policy: ${device}` }).click();
  await expect(dialog).toContainText("In a time window, from its device group");
  await mode.selectOption("Pinned to one version");
  await dialog.getByLabel("Version").fill("1.5.4");
  await dialog.getByRole("button", { name: "Save policy" }).click();
  await expect(dialog).toContainText("Pinned to one version, from this device");
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await expect(row).toContainText("Up to date");
  await devices.getByRole("combobox", { name: "State" }).selectOption("Outdated");
  await page.getByRole("button", { name: "Filter" }).click();
  await expect(devices.getByRole("row").filter({ hasText: device })).toHaveCount(0);
  await expect(
    page.getByRole("region", { name: "Version distribution" }).getByRole("row").filter({ hasText: "1.5.4" }),
  ).toBeVisible();

  await report(EXPECTED);
  await goTo(page, "Version history");
  await page.getByLabel("Device ID").fill(device);
  await page.getByRole("button", { name: "Filter" }).click();
  await expect(page.getByRole("row").nth(1)).toContainText(EXPECTED);
  await expect(page.getByRole("row").nth(1)).toContainText("1.5.4");
  await expect(page.getByRole("row")).toHaveCount(3);
  await expectAccessible(page);
});
