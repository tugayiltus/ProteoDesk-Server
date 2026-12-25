import { createHash, generateKeyPairSync, sign, type KeyObject } from "node:crypto";

import type { APIRequestContext } from "@playwright/test";

import { ADMIN, expect, expectAccessible, goTo, signIn, test } from "./console";

// The address that with-service.sh gives the service.
const PUBLIC_ADDRESS = process.env.CONSOLE_URL ?? "";

/** Sends a request that the device proves with its key, as the changed client does. */
async function prove(request: APIRequestContext, id: string, key: KeyObject, purpose: string, data: object) {
  const asked = await request.post("/api/devices/challenge", { data: { id } });
  const { challenge } = (await asked.json()) as { challenge: string };
  const body = JSON.stringify(data);
  const texts = ["proteodesk-device-proof-v1", purpose, PUBLIC_ADDRESS, id, challenge].map((text) => Buffer.from(text));
  const message = [...texts, createHash("sha256").update(body).digest()].flatMap((field) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(field.length);
    return [length, field];
  });
  return request.post(`/api/devices/${purpose}`, {
    headers: {
      "Content-Type": "application/json",
      "X-ProteoDesk-Device": id,
      "X-ProteoDesk-Challenge": challenge,
      "X-ProteoDesk-Signature": sign(null, Buffer.concat(message), key).toString("base64"),
    },
    data: Buffer.from(body),
  });
}

test("an administrator changes the ID of a device and frees the old one", async ({ page, request }, info) => {
  const owner = `ida-${info.project.name}-${info.repeatEachIndex}`.slice(0, 13);
  // A device chooses its first ID itself, so it can hold characters with a meaning in an address.
  const [device, renamed] = [`${owner}/../a?b#`, `${owner}-hq`] as const;
  const session = await request.post("/admin/v1/session", { data: ADMIN });
  const { csrf_token } = (await session.json()) as { csrf_token: string };
  const made = await request.post("/admin/v1/tokens", {
    headers: { "X-CSRF-Token": csrf_token },
    data: { name: owner, scopes: ["enroll"], days: 1 },
  });
  const { token } = (await made.json()) as { token: string };
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const pk = Buffer.from(publicKey.export({ format: "jwk" }).x ?? "", "base64url").toString("base64");
  const enrolled = await request.post("/api/devices/deploy", {
    headers: { Authorization: `Bearer ${token}` },
    data: { id: device, uuid: owner, pk },
  });
  expect(await enrolled.json()).toEqual({ result: "OK" });

  await signIn(page, ADMIN);
  await goTo(page, "Devices");
  const dialog = page.getByRole("dialog");
  const openIds = (id: string) => page.getByRole("button", { name: `Change ID: ${id}` }).click();
  await openIds(device);
  const change = async (id: string) => {
    await dialog.getByLabel("New ID").fill(id);
    await dialog.getByRole("button", { name: "Change ID" }).click();
  };
  await change(renamed);
  await expect(dialog.getByRole("alert")).toContainText("Only a verified and enabled device");
  expect((await prove(request, device, privateKey, "pending", {})).status()).toBe(200);
  await change("1");
  await expect(dialog.getByRole("alert")).toContainText("An ID starts with a letter");
  await change(renamed);
  await expect(dialog.getByRole("status")).toContainText(`Waiting for the device to take ${renamed}`);
  await expect(dialog.getByLabel("New ID")).toHaveCount(0);
  await expectAccessible(page);

  const offer = await prove(request, device, privateKey, "pending", {});
  const { id_change } = (await offer.json()) as { id_change: { number: number; id: string } };
  expect(id_change.id).toBe(renamed);
  const report = { id_change: { number: id_change.number, applied: true } };
  expect((await prove(request, device, privateKey, "result", report)).status()).toBe(204);

  await page.reload();
  await openIds(renamed);
  const changes = dialog.getByRole("region", { name: "Changes of the ID" });
  await expect(changes).toContainText(`${device} to ${renamed}: Done, asked by ${ADMIN.username}`);
  const free = dialog.getByRole("button", { name: `Free: ${device}` });
  await free.click();
  await expect(dialog.getByRole("alert")).toContainText("was not seen under its new ID yet");
  await expectAccessible(page);
  // A heartbeat proves nothing.
  await request.post("/api/heartbeat", { data: { id: renamed, uuid: owner } });
  const refused = page.waitForResponse((response) => response.request().method() === "DELETE");
  await free.click();
  expect((await refused).status()).toBe(409);
  expect((await prove(request, renamed, privateKey, "pending", {})).status()).toBe(200);
  await free.click();
  await expect(free).toHaveCount(0);
  await expect(changes).toBeVisible();
});
