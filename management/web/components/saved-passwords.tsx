"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Pager } from "@/components/console";
import { Check, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type AddressBook } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const BOOKS = { shared: "shared address books", personal: "personal address books" } as const;
type Books = keyof typeof BOOKS;
const ALL_BOOKS = Object.entries(BOOKS) as [Books, string][];

/** Allows saving device passwords. Switching off asks first, because it deletes the saved ones. */
export function SavedPasswords() {
  const refresh = useRefresh("saved-passwords", "address-books");
  const [asked, setAsked] = useState<Books>();
  const settings = useQuery({ queryKey: ["saved-passwords"], queryFn: api.savedPasswords });
  const change = useMutation({
    mutationFn: api.allowSavedPasswords,
    onSettled: async () => {
      setAsked(undefined);
      await refresh();
    },
  });
  const { data } = settings;
  const count = asked && data ? data[`${asked}_saved`] : 0;
  const send = (books: Books, allow: boolean, delete_saved: boolean) =>
    data && change.mutate({ personal: data.personal, shared: data.shared, [books]: allow, delete_saved });
  return (
    <section aria-labelledby="saved-passwords" className="grid justify-items-start gap-2">
      <h2 id="saved-passwords" className="font-semibold">
        Saved passwords
      </h2>
      <p className="text-sm text-muted-foreground">
        Everyone who can open an address book gets the device passwords saved in it. The console never shows them.
      </p>
      <ErrorMessage error={change.error ?? settings.error} />
      {data &&
        ALL_BOOKS.map(([books, label]) => (
          <Check
            key={books}
            label={`Save passwords in ${label}`}
            checked={data[books]}
            disabled={change.isPending || !(data.available || data[books])}
            onChange={(allow) => (allow || data[`${books}_saved`] === 0 ? send(books, allow, false) : setAsked(books))}
          />
        ))}
      {data && !data.available && (
        <p className="text-sm">Passwords cannot be saved, because the service has no key for secrets.</p>
      )}
      {asked && (
        <div role="group" aria-label="Confirm switching off" className="grid gap-2 rounded-md border p-3">
          <p className="text-sm">The passwords saved in {BOOKS[asked]} are deleted. This cannot be undone.</p>
          <div className="flex flex-wrap gap-2">
            <Button variant="destructive" disabled={change.isPending} onClick={() => send(asked, false, true)}>
              Switch off and delete {count} saved {count === 1 ? "password" : "passwords"}
            </Button>
            <Button variant="outline" autoFocus onClick={() => setAsked(undefined)}>
              Keep passwords
            </Button>
          </div>
        </div>
      )}
    </section>
  );
}

function knownBy(names: string[], others: number) {
  const more = others > 0 ? [`${others} ${others === 1 ? "account" : "accounts"} outside your groups`] : [];
  return [...names, ...more].join(", ");
}

/** Which passwords a shared book has, without showing them, and who else knows them. */
export function BookPasswords({ book }: { book: AddressBook }) {
  const refresh = useRefresh("saved-passwords", "address-books");
  const [page, setPage] = useState(1);
  const passwords = useQuery({
    queryKey: ["address-books", book.id, "passwords", page],
    queryFn: () => api.bookPasswords(book.id, page),
  });
  const remove = useMutation({ mutationFn: () => api.removeBookPassword(book.id), onSettled: refresh });
  return (
    <section aria-labelledby="passwords" className="grid gap-2">
      <h2 id="passwords" className="font-semibold">
        Saved passwords
      </h2>
      <p className="text-sm text-muted-foreground">
        A device uses its own password first and then the one for the whole address book. Passwords of single devices
        are changed in the RustDesk client.
      </p>
      <ErrorMessage error={remove.error ?? passwords.error} />
      <ul className="grid gap-2 text-sm">
        {passwords.data?.items.map(({ device, alias, changed_at, known_by, known_by_others }) => (
          <li key={device ?? ""} className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <p className="font-medium">
                {device ? [device, alias].filter(Boolean).join(", ") : "Whole address book"}
              </p>
              <p className="text-muted-foreground">Saved {localTime(changed_at)}</p>
              {known_by.length + known_by_others > 0 && (
                <p>
                  Known by {knownBy(known_by, known_by_others)}, who{" "}
                  {known_by.length + known_by_others === 1 ? "has" : "have"} no access any more. Change it on the{" "}
                  {device ? "device" : "devices"} too.
                </p>
              )}
            </div>
            {device === null && (
              <Button
                variant="outline"
                size="sm"
                disabled={remove.isPending}
                aria-label="Remove password of the whole address book"
                onClick={() => remove.mutate()}
              >
                Remove
              </Button>
            )}
          </li>
        ))}
      </ul>
      <Pager page={page} list={passwords} noun="saved passwords" onPage={setPage} />
      <TextForm
        label="Password for the whole address book"
        action="Save password"
        type="password"
        autoComplete="new-password"
        send={(password) => api.setBookPassword(book.id, password)}
        onSent={refresh}
      />
    </section>
  );
}
