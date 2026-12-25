import type { APIRequestContext } from "@playwright/test";

import { ADMIN, addClient, expect, expectAccessible, goTo, open, signIn, test } from "./console";

const BOOK = "Printers";
const DEVICE = "saved-pc";
const WHOLE = "for the whole book";
const SINGLE = "for one device";

/** Reads the shared book as a native client does, with what is saved for the book and its entries. */
async function readBook(request: APIRequestContext, token: string) {
  const headers = { Authorization: `Bearer ${token}` };
  const profiles = await request.post("/api/ab/shared/profiles?current=1&pageSize=100", { headers });
  const { data } = (await profiles.json()) as { data: { guid: string; name: string; info?: { password?: string } }[] };
  const book = data.find(({ name }) => name === BOOK)!;
  const reply = await request.post(`/api/ab/peers?current=1&pageSize=100&ab=${book.guid}`, { headers });
  const peers = ((await reply.json()) as { data: { id: string; password?: string }[] }).data;
  return { guid: book.guid, password: book.info?.password, peers: peers.map(({ id, password }) => [id, password]) };
}

test("passwords of a shared book are allowed, saved, listed and deleted", async ({ page, request }) => {
  const token = await addClient(request, "reader");
  const replies: Promise<string>[] = [];
  page.on("response", (response) => {
    if (response.url().includes("/admin/v1/")) {
      replies.push(response.text().catch(() => ""));
    }
  });
  await signIn(page, ADMIN);
  await goTo(page, "Address books");
  const shared = page.getByRole("checkbox", { name: "Save passwords in shared address books" });
  await expect(shared).not.toBeChecked();
  await expect(page.getByRole("checkbox", { name: "Save passwords in personal address books" })).not.toBeChecked();
  await page.getByLabel("New address book name").fill(BOOK);
  await page.getByRole("button", { name: "Add address book" }).click();
  await open(page, BOOK);
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Password for the whole address book").fill(WHOLE);
  await dialog.getByRole("button", { name: "Save password" }).click();
  await expect(dialog.getByText("Saving passwords in shared address books is switched off")).toBeVisible();
  await page.keyboard.press("Escape");

  await shared.click();
  await expect(shared).toBeChecked();
  await open(page, BOOK);
  await dialog.getByLabel("Password for the whole address book").fill(WHOLE);
  await dialog.getByRole("button", { name: "Save password" }).click();
  await expect(dialog.getByRole("listitem").filter({ hasText: "Whole address book" })).toBeVisible();
  await dialog.getByLabel("User name to share with").fill("reader");
  await dialog.getByRole("button", { name: "Share with account" }).click();
  await dialog.getByRole("combobox", { name: "Access of reader" }).selectOption("Read and write");
  await expect(dialog.getByRole("combobox", { name: "Access of reader" })).toBeEnabled();

  const { guid } = await readBook(request, token);
  const added = await request.post(`/api/ab/peer/add/${guid}`, {
    headers: { Authorization: `Bearer ${token}` },
    data: { id: DEVICE, password: SINGLE },
  });
  expect(added.status()).toBe(200);
  expect(await readBook(request, token)).toEqual({ guid, password: WHOLE, peers: [[DEVICE, SINGLE]] });

  await dialog.getByRole("button", { name: "Remove share: reader" }).click();
  const device = dialog.getByRole("listitem").filter({ hasText: DEVICE });
  await expect(device).toContainText("Known by reader, who has no access any more");
  await expectAccessible(page);
  await dialog.getByRole("button", { name: "Remove password of the whole address book" }).click();
  await expect(dialog.getByRole("listitem").filter({ hasText: "Whole address book" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("row").filter({ hasText: BOOK })).toContainText("1, change 1");

  await shared.click();
  await expect(page.getByRole("button", { name: "Keep passwords" })).toBeFocused();
  await expectAccessible(page);
  await page.getByRole("button", { name: "Keep passwords" }).click();
  await expect(shared).toBeChecked();
  await shared.click();
  await page.getByRole("button", { name: "Switch off and delete 1 saved password" }).click();
  await expect(shared).not.toBeChecked();
  await expect(page.getByRole("row").filter({ hasText: BOOK })).not.toContainText("change");

  const received = (await Promise.all(replies)).join("\n");
  expect(received).toContain(DEVICE);
  for (const secret of [WHOLE, SINGLE]) {
    expect(received).not.toContain(secret);
  }
});
