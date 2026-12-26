import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Pager } from "@/components/console";
import { Check, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { CHANNELS } from "@/components/update-policy";
import { api, type Release, type ReleaseChange } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

function stateOf({ withdrawn, paused, approved }: Release) {
  if (withdrawn) return "Withdrawn";
  if (paused) return "Paused";
  return approved ? "Approved" : "Not approved";
}

export function Releases() {
  const [page, setPage] = useState(1);
  const refresh = useRefresh("updates", "audit");
  const releases = useQuery({ queryKey: ["updates", "releases", page], queryFn: () => api.releases(page) });
  const { mutate, isPending, error } = useMutation({
    mutationFn: ({ version, change }: { version: string; change: ReleaseChange }) => api.changeRelease(version, change),
    onSuccess: refresh,
  });
  const renew = useMutation({ mutationFn: api.refreshReleases, onSuccess: refresh });
  const button = (version: string, action: string, change: ReleaseChange) => (
    <Button
      variant="outline"
      size="sm"
      aria-label={`${action}: ${version}`}
      disabled={isPending}
      onClick={() => mutate({ version, change })}
    >
      {action}
    </Button>
  );
  return (
    <section aria-labelledby="releases" className="grid gap-2">
      <h2 id="releases" className="font-semibold">
        Releases
      </h2>
      <p className="text-sm text-muted-foreground">
        The service reads a release from its update folder and takes it only with valid signatures. An approval counts
        for the mode After approval by an administrator. A paused release is offered to no device, and resuming it lets
        devices try again where it failed.
      </p>
      <TextForm label="Version in the update folder" action="Add release" send={api.addRelease} onSent={refresh} />
      <Button
        variant="outline"
        className="justify-self-start"
        disabled={renew.isPending}
        onClick={() => renew.mutate()}
      >
        Renew the signed list
      </Button>
      <ErrorMessage error={releases.error ?? error ?? renew.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Version</TableHead>
            <TableHead>Channel</TableHead>
            <TableHead>State</TableHead>
            <TableHead>Installed</TableHead>
            <TableHead>Failed</TableHead>
            <TableHead>Added</TableHead>
            <TableHead>Change</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {releases.data?.items.map((release) => {
            const { version, channel, manifest, approved, paused, withdrawn, installed, failed, added_at } = release;
            return (
              <TableRow key={version}>
                <TableCell className="font-medium">
                  {version} {manifest.security && <Badge variant="secondary">Security</Badge>}
                </TableCell>
                <TableCell>{CHANNELS[channel]}</TableCell>
                <TableCell>{stateOf(release)}</TableCell>
                <TableCell>{installed}</TableCell>
                <TableCell>{failed}</TableCell>
                <TableCell>{localTime(added_at)}</TableCell>
                <TableCell className="flex gap-2">
                  {!withdrawn && (
                    <>
                      {button(version, approved ? "Remove approval" : "Approve", { approved: !approved })}
                      {button(version, paused ? "Resume" : "Pause", { paused: !paused })}
                    </>
                  )}
                </TableCell>
              </TableRow>
            );
          })}
        </TableBody>
      </Table>
      <Pager page={page} list={releases} noun="releases" onPage={setPage} />
    </section>
  );
}

export function UpdateResults() {
  const [page, setPage] = useState(1);
  const [onlyFailed, setOnlyFailed] = useState(false);
  const results = useQuery({
    queryKey: ["updates", "results", page, onlyFailed],
    queryFn: () => api.updateResults(page, onlyFailed),
  });
  return (
    <section aria-labelledby="update-results" className="grid gap-2">
      <h2 id="update-results" className="font-semibold">
        Update results
      </h2>
      <Check
        label="Only failed updates"
        checked={onlyFailed}
        onChange={(checked) => {
          setOnlyFailed(checked);
          setPage(1);
        }}
      />
      <ErrorMessage error={results.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Device</TableHead>
            <TableHead>Version</TableHead>
            <TableHead>Result</TableHead>
            <TableHead>Reason</TableHead>
            <TableHead>Time</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {results.data?.items.map(({ rustdesk_id, version, failed, reason, at }) => (
            <TableRow key={`${rustdesk_id} ${version}`}>
              <TableCell className="font-medium">{rustdesk_id}</TableCell>
              <TableCell>{version}</TableCell>
              <TableCell>
                <Badge variant={failed ? "destructive" : "secondary"}>{failed ? "Failed" : "Installed"}</Badge>
              </TableCell>
              <TableCell>{reason}</TableCell>
              <TableCell>{localTime(at)}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={results} noun="results" onPage={setPage} />
    </section>
  );
}
