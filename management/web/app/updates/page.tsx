"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Pager } from "@/components/console";
import { Field, Select, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Releases, UpdateResults } from "@/components/releases";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { AssignedPolicy, PolicyPanel, policyText } from "@/components/update-policy";
import { ServerUpdate } from "@/components/server-update";
import { ALL_DEVICES, api, type InstalledFilter } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const STATES = { current: "Up to date", outdated: "Outdated", unknown: "Not known" };
const EVERYTHING: InstalledFilter = { device: "", os: "", version: "", device_group_id: "", state: "" };

export default function UpdatesPage() {
  return (
    <Console page="/updates">
      {(session) => (
        <>
          <h1 className="text-xl font-semibold">Updates</h1>
          <p className="text-sm text-muted-foreground">
            A device is offered the newest release that its policy allows. ProteoDesk clients do not install updates by
            themselves yet.
          </p>
          {session.is_admin && (
            <>
              <Releases />
              <ServerUpdate />
              <ExpectedVersion />
              <section aria-labelledby="global-policy" className="grid gap-2">
                <h2 id="global-policy" className="font-semibold">
                  Policy for all devices
                </h2>
                <AssignedPolicy target={ALL_DEVICES} />
              </section>
            </>
          )}
          <UpdateResults />
          <Versions />
          <Devices isAdmin={session.is_admin} />
        </>
      )}
    </Console>
  );
}

function ExpectedVersion() {
  const refresh = useRefresh("updates", "audit");
  const expected = useQuery({ queryKey: ["updates", "expected"], queryFn: api.expectedVersion });
  const clear = useMutation({ mutationFn: () => api.expectVersion(null), onSuccess: refresh });
  const version = expected.data?.version;
  return (
    <section aria-labelledby="expected-version" className="grid gap-2">
      <h2 id="expected-version" className="font-semibold">
        Outdated devices
      </h2>
      <p role="status" className="text-sm">
        {expected.data &&
          (version ? `Devices below ${version} are outdated.` : "No version is expected, so no device is outdated.")}
      </p>
      <p className="text-sm text-muted-foreground">A device with a pinned version is compared with that one.</p>
      <TextForm label="Expected version" action="Set version" send={api.expectVersion} onSent={refresh} />
      {version && (
        <Button
          variant="outline"
          className="justify-self-start"
          disabled={clear.isPending}
          onClick={() => clear.mutate()}
        >
          Expect no version
        </Button>
      )}
      <ErrorMessage error={expected.error ?? clear.error} />
    </section>
  );
}

function Versions() {
  const [page, setPage] = useState(1);
  const versions = useQuery({ queryKey: ["updates", "versions", page], queryFn: () => api.versions(page) });
  return (
    <section aria-labelledby="versions" className="grid gap-2">
      <h2 id="versions" className="font-semibold">
        Version distribution
      </h2>
      <ErrorMessage error={versions.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Version</TableHead>
            <TableHead>Devices</TableHead>
            <TableHead>Outdated</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {versions.data?.items.map(({ version, devices, outdated }) => (
            <TableRow key={version}>
              <TableCell className="font-medium">{version || "Not reported"}</TableCell>
              <TableCell>{devices}</TableCell>
              <TableCell>{outdated}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={versions} noun="versions" onPage={setPage} />
    </section>
  );
}

function Devices({ isAdmin }: { isAdmin: boolean }) {
  const [page, setPage] = useState(1);
  const [typed, setTyped] = useState(EVERYTHING);
  const [wanted, setWanted] = useState(EVERYTHING);
  const groups = useQuery({ queryKey: ["device-groups", "all"], queryFn: api.allDeviceGroups });
  const devices = useQuery({
    queryKey: ["updates", "devices", page, wanted],
    queryFn: () => api.installedVersions(page, wanted),
  });
  const change = (part: Partial<InstalledFilter>) => setTyped((before) => ({ ...before, ...part }));
  return (
    <section aria-labelledby="installed" className="grid gap-2">
      <h2 id="installed" className="font-semibold">
        Installed versions
      </h2>
      <form
        role="search"
        className="flex flex-wrap items-start gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          setWanted(typed);
          setPage(1);
        }}
      >
        <Field label="Device ID" value={typed.device} onChange={({ target }) => change({ device: target.value })} />
        <Field label="Operating system" value={typed.os} onChange={({ target }) => change({ os: target.value })} />
        <Field
          label="Installed version"
          value={typed.version}
          onChange={({ target }) => change({ version: target.value })}
        />
        <Select
          label="Device group"
          value={typed.device_group_id}
          onChange={({ target }) => change({ device_group_id: target.value })}
        >
          <option value="">All</option>
          {groups.data?.map(({ id, name }) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </Select>
        <Select label="State" value={typed.state} onChange={({ target }) => change({ state: target.value })}>
          <option value="">All</option>
          {Object.entries(STATES).map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </Select>
        <Button type="submit" variant="outline" className="mt-5.5">
          Filter
        </Button>
      </form>
      <ErrorMessage error={devices.error ?? groups.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Device</TableHead>
            <TableHead>System</TableHead>
            <TableHead>Group</TableHead>
            <TableHead>Version</TableHead>
            <TableHead>State</TableHead>
            <TableHead>Update policy</TableHead>
            <TableHead>Last seen</TableHead>
            {isAdmin && <TableHead>Change</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {devices.data?.items.map((device) => (
            <TableRow key={device.id}>
              <TableCell className="font-medium">{device.rustdesk_id}</TableCell>
              <TableCell>{device.os}</TableCell>
              <TableCell>{device.device_group}</TableCell>
              <TableCell>{device.version || "Not reported"}</TableCell>
              <TableCell>
                <Badge variant={device.state === "outdated" ? "destructive" : "secondary"}>
                  {STATES[device.state]}
                </Badge>
              </TableCell>
              <TableCell>{policyText(device.mode, device.source)}</TableCell>
              <TableCell>{localTime(device.last_seen_at)}</TableCell>
              {isAdmin && (
                <TableCell>
                  <PolicyPanel id={device.id} name={device.rustdesk_id} mode={device.mode} source={device.source} />
                </TableCell>
              )}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={devices} noun="devices" onPage={setPage} />
    </section>
  );
}
