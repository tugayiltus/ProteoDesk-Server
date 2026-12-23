import type { Page } from "@playwright/test";

import { ADMIN, addClient, expect, expectAccessible, goTo, open, signIn, test } from "./console";

const openStrategy = (page: Page, name: string) => page.getByRole("button", { name: `Strategy: ${name}` }).click();

test("a strategy is edited, rolled back and assigned in the order device, owner, device group", async ({
  page,
  request,
}, { project, repeatEachIndex }) => {
  const suffix = `${project.name}-${repeatEachIndex}`;
  const [owner, group, quiet, open_] = ["nora", "Hall", "Quiet", "Loud"].map((name) => `${name}-${suffix}`) as [
    string,
    string,
    string,
    string,
  ];
  const device = `${owner}-pc`;
  await addClient(request, owner);
  await signIn(page, ADMIN);
  const dialog = page.getByRole("dialog");

  await goTo(page, "Strategies");
  for (const name of [quiet, open_]) {
    await page.getByLabel("New strategy name").fill(name);
    await page.getByRole("button", { name: "Add strategy" }).click();
    await expect(page.getByRole("row").filter({ hasText: name })).toContainText("No options");
  }
  await expectAccessible(page);

  await open(page, quiet);
  const add = dialog.getByLabel("Add an option");
  await add.selectOption("enable-audio");
  await dialog.getByLabel("enable-audio", { exact: true }).selectOption("Off");
  await add.selectOption("auto-disconnect-timeout");
  await dialog.getByLabel("auto-disconnect-timeout", { exact: true }).fill("1441");
  await dialog.getByRole("button", { name: "Save options" }).click();
  await expect(dialog.getByRole("alert")).toContainText("a value that it does not take");
  await dialog.getByLabel("auto-disconnect-timeout", { exact: true }).fill("30");
  await dialog.getByRole("button", { name: "Save options" }).click();
  const revisions = dialog.getByRole("region", { name: "Revisions" }).getByRole("listitem");
  await expect(revisions.first()).toContainText("Revision 2");
  await expect(revisions.first()).toContainText("auto-disconnect-timeout: 30, enable-audio: Off");
  await expectAccessible(page);

  await dialog.getByRole("button", { name: "Remove: enable-audio" }).click();
  await dialog.getByRole("button", { name: "Save options" }).click();
  await expect(revisions.first()).toContainText("Revision 3");
  await dialog.getByRole("button", { name: "Use again: revision 2" }).click();
  await expect(revisions.first()).toContainText("Revision 4, a copy of 2");
  await expect(dialog.getByLabel("enable-audio", { exact: true })).toHaveValue("N");
  await page.keyboard.press("Escape");

  await goTo(page, "Device groups");
  await page.getByLabel("New group name").fill(group);
  await page.getByRole("button", { name: "Add group" }).click();
  await open(page, group);
  const choice = dialog.getByLabel("Assigned strategy");
  const assign = async (name: string) => {
    await choice.selectOption(name);
    await expect(choice).toBeEnabled();
    await expect(choice.getByRole("option", { name })).toHaveJSProperty("selected", true);
  };
  await assign(open_);
  await page.keyboard.press("Escape");

  await goTo(page, "Devices");
  const state = dialog.getByRole("status");
  await openStrategy(page, device);
  await expect(state).toContainText("No strategy applies");
  await page.keyboard.press("Escape");
  // The strategy is opened before the new group is saved, and has to follow it.
  await page.route("**/admin/v1/devices/*", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 1000));
    await route.continue();
  });
  await page.getByRole("combobox", { name: `Device group: ${device}` }).selectOption(group);
  await openStrategy(page, device);
  await expect(state).toContainText(`${open_}, revision 1, applies. It comes from its device group.`);
  await expect(state).toContainText("Not supported by this client, or it has not asked yet.");
  await page.keyboard.press("Escape");

  await goTo(page, "Accounts");
  await openStrategy(page, owner);
  await assign(quiet);
  await expectAccessible(page);
  await page.keyboard.press("Escape");

  await goTo(page, "Devices");
  await openStrategy(page, device);
  await expect(state).toContainText(`${quiet}, revision 4, applies. It comes from its owner.`);
  await assign(open_);
  await expect(state).toContainText("It comes from this device.");
  await expectAccessible(page);
  await page.keyboard.press("Escape");

  await goTo(page, "Strategies");
  await open(page, quiet);
  await dialog.getByRole("button", { name: "Delete strategy" }).click();
  await dialog.getByRole("button", { name: `Delete ${quiet}` }).click();
  await expect(dialog.getByRole("alert")).toContainText("The strategy is still assigned");
});

test("the console tells how far a device got", async ({ page, request }, { project, repeatEachIndex }) => {
  const owner = `omar-${project.name}-${repeatEachIndex}`;
  await addClient(request, owner);
  const strategy = { id: "s", name: "Quiet", revision: 2, options: {} };
  const sent = {
    revision: 5,
    offered_at: "2026-12-01T10:00:00Z",
    applied_revision: null as number | null,
    applied_at: null as string | null,
    rejected: [] as string[],
  };
  const applied = { ...sent, applied_revision: 5, applied_at: "2026-12-01T10:05:00Z" };
  const cases = [
    { current: false, delivery: applied, text: "The device has not asked for the last change yet." },
    { current: true, delivery: sent, text: "The device has not reported the result yet." },
    { current: true, delivery: { ...sent, applied_revision: 4 }, text: "The device has not reported the result yet." },
    { current: true, delivery: applied, text: "The device reported it as applied on" },
    { current: true, delivery: { ...applied, rejected: ["access-mode"] }, text: "except: access-mode." },
  ];
  let answer = cases[0];
  // The states need a client with ProteoDesk support, so the answers are made up here. The API tests cover the real ones.
  await page.route("**/admin/v1/devices/*/strategy", (route) =>
    route.fulfill({ json: { source: "user", strategy, current: answer?.current, delivery: answer?.delivery } }),
  );
  await signIn(page, ADMIN);
  await goTo(page, "Devices");
  for (answer of cases) {
    await openStrategy(page, `${owner}-pc`);
    await expect(page.getByRole("dialog").getByRole("status")).toContainText(answer.text);
    await page.keyboard.press("Escape");
  }
});
