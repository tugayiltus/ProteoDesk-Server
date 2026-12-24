import { useMutation } from "@tanstack/react-query";
import { useId, useState } from "react";

import { Panel } from "@/components/console";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type Connection } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const DISCONNECTS: Record<NonNullable<Connection["disconnect"]>, string> = {
  waiting: "Waiting for the device to end the session.",
  confirmed: "The device confirmed the end of the session.",
  expired: "The device did not confirm the end within 60 seconds. It is offline or its client does not support this.",
};

type PanelProps = { connection: Connection; username: string; mayDisconnect: boolean };

/** Opens a connection: its notes, and the end of its session. */
export function ConnectionPanel({ connection, username, mayDisconnect }: PanelProps) {
  const hasSession = connection.state !== "refused" && connection.state !== "allowed";
  const mayRun = connection.disconnect !== "waiting" && connection.disconnect !== "confirmed";
  return (
    <Panel
      title={`Connection to ${connection.device}`}
      description={`By ${connection.user ?? "nobody"} on ${localTime(connection.decided_at)}`}
      trigger={
        <Button
          variant="outline"
          size="sm"
          aria-label={`Open: ${connection.device}, ${localTime(connection.decided_at)}`}
        >
          Open
        </Button>
      }
    >
      {connection.disconnect && (
        <p role="status" className="text-sm">
          {DISCONNECTS[connection.disconnect]}
        </p>
      )}
      {mayDisconnect && hasSession && mayRun && (
        <>
          {connection.ended_at && (
            <p className="text-sm">
              The device reported the end, but a report is no proof. Disconnect makes sure that the session is over.
            </p>
          )}
          <Disconnect id={connection.id} />
        </>
      )}
      <Notes connection={connection} username={username} />
    </Panel>
  );
}

function Disconnect({ id }: { id: string }) {
  const refresh = useRefresh("connections");
  const { mutate, isPending, error } = useMutation({ mutationFn: () => api.disconnect(id), onSettled: refresh });
  return (
    <>
      <ErrorMessage error={error} />
      <Button variant="destructive" className="justify-self-start" disabled={isPending} onClick={() => mutate()}>
        Disconnect
      </Button>
    </>
  );
}

function Notes({ connection, username }: Pick<PanelProps, "connection" | "username">) {
  const id = useId();
  const [text, setText] = useState(connection.notes.find(({ author }) => author === username)?.text ?? "");
  const refresh = useRefresh("connections");
  const { mutate, isPending, error } = useMutation({
    mutationFn: () => api.writeNote(connection.id, text),
    onSuccess: refresh,
  });
  return (
    <section aria-labelledby={`${id}-title`} className="grid gap-2">
      <h3 id={`${id}-title`} className="text-sm font-medium">
        Notes
      </h3>
      <ul className="grid gap-1 text-sm">
        {connection.notes.map((note) => (
          <li key={`${note.author} ${note.changed_at}`} className="break-words whitespace-pre-wrap">
            {note.author}, {localTime(note.changed_at)}: {note.text}
          </li>
        ))}
      </ul>
      <ErrorMessage error={error} />
      <form
        className="grid gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          mutate();
        }}
      >
        <label htmlFor={id} className="text-sm font-medium">
          Your note
        </label>
        <textarea
          id={id}
          rows={3}
          maxLength={2000}
          value={text}
          onChange={(event) => setText(event.target.value)}
          aria-describedby={`${id}-help`}
          className="rounded-md border bg-background px-3 py-2 text-sm"
        />
        <p id={`${id}-help`} className="text-sm text-muted-foreground">
          Only you can change it. An empty note is deleted.
        </p>
        <Button type="submit" className="justify-self-start" disabled={isPending}>
          Save note
        </Button>
      </form>
    </section>
  );
}
