import { useQuery } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";

import { Pager } from "@/components/console";
import { Field } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { logFile, type LogName, type Page } from "@/lib/api";

/** How often a log is read again while a device still has to answer. */
const WAITING_MS = 2000;

type LogProps<T> = {
  name: LogName;
  title: string;
  about: string;
  filter?: string;
  columns: string[];
  read: (page: number, wanted: string) => Promise<Page<T>>;
  isWaiting?: (row: T) => boolean;
  children: (row: T) => ReactNode;
};

/** A log with a filter, pages and a file of all rows that the filter leaves. */
export function Log<T>({ name, title, about, filter = "Device ID", columns, read, isWaiting, children }: LogProps<T>) {
  const [page, setPage] = useState(1);
  const [typed, setTyped] = useState("");
  const [wanted, setWanted] = useState("");
  const log = useQuery({
    queryKey: [name, page, wanted],
    queryFn: () => read(page, wanted),
    refetchInterval: ({ state }) => (isWaiting && state.data?.items.some(isWaiting) ? WAITING_MS : false),
  });
  return (
    <>
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-xl font-semibold">{title}</h1>
        <div className="flex gap-2">
          <Button variant="outline" asChild>
            <a href={logFile(name, wanted)}>Download CSV</a>
          </Button>
          <Button variant="outline" disabled={log.isFetching} onClick={() => log.refetch()}>
            Refresh
          </Button>
        </div>
      </div>
      <p className="text-sm text-muted-foreground">{about}</p>
      <form
        role="search"
        className="flex items-start gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          setWanted(typed.trim());
          setPage(1);
        }}
      >
        <Field
          label={filter}
          hint="Exact match. Leave empty to see all."
          value={typed}
          onChange={(event) => setTyped(event.target.value)}
        />
        <Button type="submit" variant="outline" className="mt-5.5">
          Filter
        </Button>
      </form>
      <ErrorMessage error={log.error} />
      <Table>
        <TableHeader>
          <TableRow>
            {columns.map((column) => (
              <TableHead key={column}>{column}</TableHead>
            ))}
          </TableRow>
        </TableHeader>
        <TableBody>{log.data?.items.map(children)}</TableBody>
      </Table>
      <Pager page={page} list={log} noun="records" onPage={setPage} />
    </>
  );
}
