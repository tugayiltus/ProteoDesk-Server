"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Delete, Pager, Panel } from "@/components/console";
import { Select, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { BookPasswords, SavedPasswords } from "@/components/saved-passwords";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { RULES, api, type AddressBook, type Rule, type Session } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const ALL_RULES = Object.entries(RULES);
const EVERYONE = "everyone";

export default function AddressBooksPage() {
  return <Console page="/address-books">{(session) => <AddressBooks session={session} />}</Console>;
}

function AddressBooks({ session }: { session: Session }) {
  const refresh = useRefresh("address-books");
  const [page, setPage] = useState(1);
  const books = useQuery({ queryKey: ["address-books", page], queryFn: () => api.addressBooks(page) });
  return (
    <>
      <h1 className="text-xl font-semibold">Shared address books</h1>
      <p className="text-sm text-muted-foreground">
        The entries are shown and changed in the RustDesk client. Personal address books are not listed here.
      </p>
      {session.is_admin && (
        <TextForm
          label="New address book name"
          action="Add address book"
          send={(name) => api.createAddressBook(name)}
          onSent={refresh}
        />
      )}
      <ErrorMessage error={books.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Owner</TableHead>
            <TableHead>Entries</TableHead>
            <TableHead>Shares</TableHead>
            <TableHead>Saved passwords</TableHead>
            <TableHead>Actions</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {books.data?.items.map((book) => (
            <TableRow key={book.id}>
              <TableCell className="font-medium">{book.name}</TableCell>
              <TableCell>{book.owner ?? "Outside your groups"}</TableCell>
              <TableCell>{book.entries}</TableCell>
              <TableCell>{book.shares}</TableCell>
              <TableCell>
                {book.saved_passwords}
                {book.known_passwords > 0 && `, change ${book.known_passwords}`}
              </TableCell>
              <TableCell>
                <Panel
                  title={book.name}
                  description="The owner always has full control."
                  trigger={
                    <Button variant="outline" size="sm" aria-label={`Open: ${book.name}`}>
                      Open
                    </Button>
                  }
                >
                  <BookDetails book={book} global={session.is_admin} />
                </Panel>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={books} noun="address books" onPage={setPage} />
      {session.is_admin && <SavedPasswords />}
    </>
  );
}

function BookDetails({ book, global }: { book: AddressBook; global: boolean }) {
  const refresh = useRefresh("address-books");
  return (
    <>
      <TextForm
        label="Address book name"
        action="Rename"
        initial={book.name}
        send={(name) => api.changeAddressBook(book.id, { name })}
        onSent={refresh}
      />
      {global && (
        <TextForm
          label="User name of the owner"
          action="Change owner"
          initial={book.owner ?? ""}
          send={(owner) => api.changeAddressBook(book.id, { owner })}
          onSent={refresh}
        />
      )}
      <Shares book={book} global={global} />
      <BookPasswords book={book} />
      {global && (
        <Delete
          noun="address book"
          name={book.name}
          effect="Everyone loses this address book and its entries. This cannot be undone."
          send={async () => {
            await api.deleteAddressBook(book.id);
            await refresh();
          }}
        />
      )}
    </>
  );
}

function Shares({ book, global }: { book: AddressBook; global: boolean }) {
  const refresh = useRefresh("address-books");
  const [page, setPage] = useState(1);
  const shares = useQuery({
    queryKey: ["address-books", book.id, "shares", page],
    queryFn: () => api.shares(book.id, page),
  });
  const change = useMutation({
    mutationFn: ({ share, rule }: { share: string; rule: Rule }) => api.changeShare(book.id, share, rule),
    onSettled: refresh,
  });
  const remove = useMutation({ mutationFn: (share: string) => api.removeShare(book.id, share), onSettled: refresh });
  const pending = change.isPending || remove.isPending;
  const others = shares.data?.others ?? 0;
  return (
    <section aria-labelledby="shares" className="grid gap-2">
      <h2 id="shares" className="font-semibold">
        Shared with
      </h2>
      <p className="text-sm text-muted-foreground">
        A new share allows reading only. If several shares reach one account, the strongest one counts. Full control
        also opens this page of the console.
      </p>
      <ErrorMessage error={change.error ?? remove.error ?? shares.error} />
      <ul className="grid gap-2 text-sm">
        {shares.data?.items.map(({ id, kind, name, rule }) => {
          const locked = pending || (kind === EVERYONE && !global);
          return (
            <li key={id} className="flex flex-wrap items-end justify-between gap-2">
              <Select
                label={kind === "user_group" ? `Access of the group ${name}` : `Access of ${name}`}
                value={rule}
                disabled={locked}
                onChange={(event) => change.mutate({ share: id, rule: event.target.value as Rule })}
              >
                {ALL_RULES.map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </Select>
              <Button
                variant="outline"
                size="sm"
                disabled={locked}
                aria-label={`Remove share: ${name}`}
                onClick={() => remove.mutate(id)}
              >
                Remove
              </Button>
            </li>
          );
        })}
      </ul>
      {others > 0 && (
        <p className="text-sm text-muted-foreground">
          {others === 1 ? "1 more share is" : `${others} more shares are`} with accounts or groups that you may not see.
        </p>
      )}
      <Pager page={page} list={shares} noun="shares" onPage={setPage} />
      <TextForm
        label="User name to share with"
        action="Share with account"
        send={(username) => api.addShare(book.id, { username })}
        onSent={refresh}
      />
      <GroupShare book={book} global={global} />
    </section>
  );
}

function GroupShare({ book, global }: { book: AddressBook; global: boolean }) {
  const refresh = useRefresh("address-books");
  const [target, setTarget] = useState("");
  const groups = useQuery({ queryKey: ["user-groups", "all"], queryFn: api.allUserGroups });
  const share = useMutation({
    mutationFn: () => api.addShare(book.id, target === EVERYONE ? { everyone: true } : { user_group_id: target }),
    onSuccess: () => {
      setTarget("");
      void refresh();
    },
  });
  if (!global && groups.data?.length === 0) {
    return null;
  }
  return (
    <form
      className="flex flex-wrap items-end gap-2"
      onSubmit={(event) => {
        event.preventDefault();
        share.mutate();
      }}
    >
      <Select label="Group to share with" value={target} onChange={(event) => setTarget(event.target.value)}>
        <option value="">Choose a group</option>
        {global && <option value={EVERYONE}>Everyone</option>}
        {groups.data?.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <Button type="submit" variant="outline" disabled={target === "" || share.isPending}>
        Share with group
      </Button>
      <ErrorMessage error={share.error ?? groups.error} />
    </form>
  );
}
