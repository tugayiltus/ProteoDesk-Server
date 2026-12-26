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
  await dialog.getByLabel("Version", { exact: true }).fill("1.5.4");
  await dialog.getByRole("button", { name: "Save policy" }).click();
  await expect(dialog).toContainText("Pinned to one version, from this device");
  await dialog.getByLabel("Version to install").fill("9.9.9");
  await dialog.getByRole("button", { name: "Start update" }).click();
  await expect(dialog.getByRole("alert")).toBeVisible();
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

test("an administrator approves, stops and resumes a release", async ({ page }) => {
  // The service of these tests has no signed release, so the list comes from here.
  const release = {
    version: "1.5.6",
    channel: "stable",
    manifest: { security: true },
    added_at: "2026-12-26T01:00:00Z",
    approved: false,
    paused: false,
    withdrawn: false,
    installed: 4,
    failed: 1,
  };
  const old = { ...release, version: "1.5.5", manifest: { security: false }, withdrawn: true };
  await page.route("**/admin/v1/updates/releases?*", (route) =>
    route.fulfill({ json: { total: 2, items: [release, old] } }),
  );
  await page.route("**/admin/v1/updates/releases/1.5.6", async (route) => {
    expect(route.request().method()).toBe("PATCH");
    Object.assign(release, route.request().postDataJSON());
    await route.fulfill({ status: 204 });
  });
  const result = {
    rustdesk_id: "broken-pc",
    version: "1.5.6",
    failed: true,
    reason: "disk full",
    at: release.added_at,
  };
  const good = { ...result, rustdesk_id: "good-pc", failed: false, reason: "" };
  await page.route("**/admin/v1/updates/results?*", (route) => {
    const items = route.request().url().includes("failed=true") ? [result] : [result, good];
    return route.fulfill({ json: { total: items.length, items } });
  });
  await signIn(page, ADMIN);
  await goTo(page, "Updates");

  const releases = page.getByRole("region", { name: "Releases" });
  const row = releases.getByRole("row").filter({ hasText: "1.5.6" });
  await expect(row).toContainText("Security");
  await expect(row).toContainText("Not approved");
  await row.getByRole("button", { name: "Approve: 1.5.6" }).click();
  await expect(row.getByRole("button", { name: "Remove approval: 1.5.6" })).toBeVisible();
  await row.getByRole("button", { name: "Pause: 1.5.6" }).click();
  await expect(row).toContainText("Paused");
  await row.getByRole("button", { name: "Resume: 1.5.6" }).click();
  await expect(row).toContainText("Approved");
  const withdrawn = releases.getByRole("row").filter({ hasText: "1.5.5" });
  await expect(withdrawn).toContainText("Withdrawn");
  await expect(withdrawn.getByRole("button")).toHaveCount(0);

  const results = page.getByRole("region", { name: "Update results" });
  await expect(results.getByRole("row")).toHaveCount(3);
  await results.getByRole("checkbox", { name: "Only failed updates" }).click();
  await expect(results.getByRole("row")).toHaveCount(2);
  await expect(results.getByRole("row").nth(1)).toContainText("disk full");
  await expectAccessible(page);

  // The service itself answers here: it has no folder with releases.
  await page.unroute("**/admin/v1/updates/releases?*");
  await releases.getByLabel("Version in the update folder").fill("1.5.6");
  await releases.getByRole("button", { name: "Add release" }).click();
  await expect(releases.getByRole("alert")).toContainText("No update folder is configured");
});
