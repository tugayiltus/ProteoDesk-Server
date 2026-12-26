import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Panel } from "@/components/console";
import { Check, Field, Select, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type PolicyTarget, type UpdateMode, type UpdatePolicy } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const MODES: Record<UpdateMode, string> = {
  disabled: "Disabled",
  automatic: "Automatic",
  approval: "After approval by an administrator",
  manual: "Manual",
  security_only: "Security updates only",
  scheduled: "In a time window",
  staged: "In stages",
  pinned: "Pinned to one version",
};
const MODE_NAMES = Object.keys(MODES) as UpdateMode[];
export const CHANNELS = { stable: "Stable", beta: "Beta", preview: "Preview" };
const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const SOURCES = { device: "this device", device_group: "its device group", global: "the policy for all devices" };

/** Which policy counts for a device and where it comes from. */
export const policyText = (mode: UpdateMode, source: keyof typeof SOURCES) => `${MODES[mode]}, from ${SOURCES[source]}`;

/** What is typed for all modes, so that a change of the mode loses nothing. */
type Draft = {
  mode: UpdateMode | "";
  channel: UpdatePolicy["channel"];
  days: number[];
  from: string;
  to: string;
  pilot: string;
  percent: string;
  failures: string;
  version: string;
};

function draftOf(policy: UpdatePolicy | null): Draft {
  const rule = policy?.rule;
  return {
    mode: rule?.mode ?? "",
    channel: policy?.channel ?? "stable",
    days: rule?.mode === "scheduled" ? rule.days : [],
    from: rule?.mode === "scheduled" ? rule.from : "22:00",
    to: rule?.mode === "scheduled" ? rule.to : "04:00",
    pilot: rule?.mode === "staged" ? rule.pilot_group_id : "",
    percent: String(rule?.mode === "staged" ? rule.percent : 10),
    failures: String(rule?.mode === "staged" ? rule.max_failures : 5),
    version: rule?.mode === "pinned" ? rule.version : "",
  };
}

function ruleOf(mode: UpdateMode, draft: Draft): UpdatePolicy["rule"] {
  switch (mode) {
    case "scheduled":
      return { mode, days: draft.days, from: draft.from, to: draft.to };
    case "staged":
      return {
        mode,
        pilot_group_id: draft.pilot,
        percent: Number(draft.percent),
        max_failures: Number(draft.failures),
      };
    case "pinned":
      return { mode, version: draft.version.trim() };
    default:
      return { mode };
  }
}

type FormProps = { target: PolicyTarget; policy: UpdatePolicy | null; optional: boolean };

function PolicyForm({ target, policy, optional }: FormProps) {
  const refresh = useRefresh("update-policy", "updates", "audit");
  const [draft, setDraft] = useState(() => draftOf(policy));
  const { mode } = draft;
  const save = useMutation({
    mutationFn: () => api.setUpdatePolicy(target, mode ? { channel: draft.channel, rule: ruleOf(mode, draft) } : null),
    onSuccess: refresh,
  });
  const change = (part: Partial<Draft>) => {
    save.reset();
    setDraft((before) => ({ ...before, ...part }));
  };
  return (
    <form
      className="grid gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        save.mutate();
      }}
    >
      <Select label="Mode" value={mode} onChange={({ target }) => change({ mode: target.value as Draft["mode"] })}>
        {optional && <option value="">None, the next level counts</option>}
        {MODE_NAMES.map((name) => (
          <option key={name} value={name}>
            {MODES[name]}
          </option>
        ))}
      </Select>
      {mode && mode !== "disabled" && (
        <Select
          label="Channel"
          value={draft.channel}
          onChange={({ target }) => change({ channel: target.value as Draft["channel"] })}
        >
          {Object.entries(CHANNELS).map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </Select>
      )}
      {mode === "scheduled" && <WindowFields window={draft} zone=" (UTC)" change={change} />}
      {mode === "staged" && <Stages draft={draft} change={change} />}
      {mode === "pinned" && (
        <Field
          label="Version"
          hint="Devices stay on this version."
          value={draft.version}
          onChange={({ target }) => change({ version: target.value })}
        />
      )}
      <ErrorMessage error={save.error} />
      <div className="flex items-center gap-3">
        <Button type="submit" variant="outline" disabled={save.isPending}>
          Save policy
        </Button>
        <p role="status" className="text-sm">
          {save.isSuccess && "Saved"}
        </p>
      </div>
    </form>
  );
}

type PartProps = { draft: Draft; change: (part: Partial<Draft>) => void };

type WindowTimes = Pick<Draft, "days" | "from" | "to">;
type WindowProps = { window: WindowTimes; zone?: string; change: (part: Partial<WindowTimes>) => void };

/** The days and times of a window. The zone is a part of the labels. */
export function WindowFields({ window, zone = "", change }: WindowProps) {
  return (
    <>
      <fieldset className="grid gap-2">
        <legend className="mb-2 text-sm font-medium">Days on which the window starts</legend>
        {DAYS.map((name, index) => {
          const day = index + 1;
          const others = window.days.filter((other) => other !== day);
          return (
            <Check
              key={name}
              label={name}
              checked={window.days.includes(day)}
              onChange={(checked) => change({ days: checked ? [...others, day].sort() : others })}
            />
          );
        })}
      </fieldset>
      <Field
        label={`From${zone}`}
        type="time"
        value={window.from}
        onChange={({ target }) => change({ from: target.value })}
      />
      <Field
        label={`To${zone}`}
        type="time"
        hint="An earlier time than the start means the next day."
        value={window.to}
        onChange={({ target }) => change({ to: target.value })}
      />
    </>
  );
}

function Stages({ draft, change }: PartProps) {
  const groups = useQuery({ queryKey: ["device-groups", "all"], queryFn: api.allDeviceGroups });
  return (
    <>
      <Select
        label="Pilot group"
        required
        value={draft.pilot}
        onChange={({ target }) => change({ pilot: target.value })}
      >
        <option value="">Choose a group</option>
        {groups.data?.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <ErrorMessage error={groups.error} />
      <Field
        label="Other devices, percent"
        type="number"
        min={1}
        max={100}
        required
        value={draft.percent}
        onChange={({ target }) => change({ percent: target.value })}
      />
      <Field
        label="Allowed failures, percent"
        type="number"
        min={0}
        max={100}
        required
        hint="The rollout stops when more installations fail."
        value={draft.failures}
        onChange={({ target }) => change({ failures: target.value })}
      />
    </>
  );
}

/** The policy that a level itself has. Without a policy the next level counts. */
export function AssignedPolicy({ target }: { target: PolicyTarget }) {
  const assigned = useQuery({ queryKey: ["update-policy", target], queryFn: () => api.updatePolicy(target) });
  return (
    <>
      {assigned.data && <PolicyForm target={target} policy={assigned.data.policy} optional={target !== ""} />}
      <ErrorMessage error={assigned.error} />
    </>
  );
}

type DeviceProps = { id: string; name: string; mode: UpdateMode; source: keyof typeof SOURCES };

/** Opens the policy of a device from its row in a list. */
export function PolicyPanel({ id, name, mode, source }: DeviceProps) {
  const refresh = useRefresh("updates", "audit");
  const [started, setStarted] = useState("");
  const start = async (version: string) => {
    setStarted("");
    await api.startUpdate(id, version);
    setStarted(version);
  };
  return (
    <Panel
      title={`Update policy of ${name}`}
      description="A device takes its own policy, else the one of its device group, else the one for all devices."
      trigger={
        <Button variant="outline" size="sm" aria-label={`Update policy: ${name}`}>
          Policy
        </Button>
      }
    >
      <p className="text-sm">{policyText(mode, source)}</p>
      <AssignedPolicy target={`/devices/${id}`} />
      <section aria-labelledby="start-update" className="grid gap-2">
        <h3 id="start-update" className="font-semibold">
          Manual update
        </h3>
        <p className="text-sm text-muted-foreground">
          In the mode Manual the device is offered the version that is started here. In the other modes a start lets it
          try a failed version again.
        </p>
        <TextForm label="Version to install" action="Start update" send={start} onSent={refresh} />
        <p role="status" className="text-sm">
          {started && `The update to ${started} is started.`}
        </p>
      </section>
    </Panel>
  );
}
