"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useState, type ReactNode } from "react";

import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { ApiError, PAGE_SIZE, api, type Right, type Session } from "@/lib/api";

const MEMBER_RIGHTS: Right[] = ["view_members", "manage_members"];
const DEVICE_RIGHTS: Right[] = ["assign_devices"];
const oneOf = (rights: Right[]) => (session: Session) => rights.some((right) => session.rights.includes(right));
/** The pages, and who besides global administrators sees them. */
const PAGES = [
  { href: "/users", label: "Accounts", allowed: oneOf(MEMBER_RIGHTS) },
  { href: "/user-groups", label: "User groups", allowed: oneOf(MEMBER_RIGHTS) },
  { href: "/devices", label: "Devices", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/device-groups", label: "Device groups", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/control-roles", label: "Control roles", allowed: () => false },
  { href: "/strategies", label: "Strategies", allowed: () => false },
  { href: "/updates", label: "Updates", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/version-history", label: "Version history", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/connections", label: "Connections", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/files", label: "File transfers", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/alarms", label: "Alarms", allowed: oneOf(DEVICE_RIGHTS) },
  { href: "/audit", label: "Administration log", allowed: () => false },
  { href: "/address-books", label: "Address books", allowed: (session: Session) => session.address_books },
  { href: "/tokens", label: "API tokens", allowed: () => false },
  { href: "/mail", label: "Email", allowed: () => false },
  { href: "/sign-in-providers", label: "Sign-in providers", allowed: () => false },
  { href: "/account", label: "My account", allowed: () => true },
] as const;

type ConsoleProps = { page: (typeof PAGES)[number]["href"]; children: (session: Session) => ReactNode };

/** The frame of every page behind the sign-in. The API decides what each account may do. */
export function Console({ page, children }: ConsoleProps) {
  const router = useRouter();
  const session = useQuery({ queryKey: ["session"], queryFn: api.session });
  const queries = useQueryClient();
  const signOut = useMutation({
    mutationFn: api.signOut,
    onSuccess: () => {
      queries.clear();
      router.replace("/sign-in");
    },
  });
  const ended = session.error instanceof ApiError && session.error.status === 401;
  const pages = PAGES.filter(({ allowed }) => session.data && (session.data.is_admin || allowed(session.data)));
  const elsewhere = pages.some(({ href }) => href === page) ? undefined : pages[0]?.href;
  const target = ended ? "/sign-in" : elsewhere;
  useEffect(() => {
    if (target) {
      router.replace(target);
    }
  }, [router, target]);

  if (!session.data || target) {
    return (
      <main className="mx-auto max-w-5xl p-4">
        {session.error && !ended ? <ErrorMessage error={session.error} /> : <p role="status">Loading</p>}
      </main>
    );
  }
  return (
    <>
      <header className="border-b">
        <div className="mx-auto flex max-w-5xl flex-wrap items-center gap-4 p-4">
          <span className="font-semibold">ProteoDesk</span>
          <nav aria-label="Main" className="mr-auto flex flex-wrap gap-4 text-sm">
            {pages.map(({ href, label }) => (
              <Link
                key={href}
                href={href}
                aria-current={href === page ? "page" : undefined}
                className="aria-[current=page]:font-semibold aria-[current=page]:underline"
              >
                {label}
              </Link>
            ))}
          </nav>
          <span className="text-sm">{session.data.username}</span>
          <Button variant="outline" size="sm" disabled={signOut.isPending} onClick={() => signOut.mutate()}>
            Sign out
          </Button>
        </div>
      </header>
      <main className="mx-auto grid max-w-5xl gap-4 p-4">
        <ErrorMessage error={signOut.error} />
        {children(session.data)}
      </main>
    </>
  );
}

type PagerProps = {
  page: number;
  list: { data?: { total: number }; isPending: boolean };
  noun: string;
  onPage: (page: number) => void;
};

export function Pager({ page, list, noun, onPage }: PagerProps) {
  const pages = Math.max(1, Math.ceil((list.data?.total ?? 0) / PAGE_SIZE));
  return (
    <nav aria-label={`Pages of ${noun}`} className="flex items-center gap-4 text-sm">
      <Button variant="outline" size="sm" disabled={page <= 1} onClick={() => onPage(page - 1)}>
        Previous
      </Button>
      <span role="status">
        {list.data && `Page ${page} of ${pages}, ${list.data.total} ${noun}`}
        {list.isPending && "Loading"}
      </span>
      <Button variant="outline" size="sm" disabled={page >= pages} onClick={() => onPage(page + 1)}>
        Next
      </Button>
    </nav>
  );
}

type PanelProps = { trigger: ReactNode; title: string; description: string; children: ReactNode };

/** A dialog that a button opens. */
export function Panel({ trigger, title, description, children }: PanelProps) {
  return (
    <Dialog>
      <DialogTrigger asChild>{trigger}</DialogTrigger>
      <DialogContent className="max-h-[90vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        {children}
      </DialogContent>
    </Dialog>
  );
}

type DeleteProps = { noun: string; name: string; effect: string; send: () => Promise<unknown> };

/** Deletes only after a second, separate confirmation that names the effect. */
export function Delete({ noun, name, effect, send }: DeleteProps) {
  const [asked, setAsked] = useState(false);
  const { mutate, isPending, error } = useMutation({ mutationFn: send });
  if (!asked) {
    return (
      <Button variant="outline" className="justify-self-start" onClick={() => setAsked(true)}>
        Delete {noun}
      </Button>
    );
  }
  return (
    <div role="group" aria-label="Confirm deletion" className="grid gap-2 rounded-md border p-3">
      <p className="text-sm">{effect}</p>
      <ErrorMessage error={error} />
      <div className="flex gap-2">
        <Button variant="destructive" disabled={isPending} onClick={() => mutate()}>
          Delete {name}
        </Button>
        <Button variant="outline" autoFocus onClick={() => setAsked(false)}>
          Keep {noun}
        </Button>
      </div>
    </div>
  );
}
