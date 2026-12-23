"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Delete, Pager, Panel } from "@/components/console";
import { Field, Select, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { api, type Option, type Strategy } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const VALUES: Record<string, string> = { Y: "On", N: "Off" };

export default function StrategiesPage() {
  return <Console page="/strategies">{() => <Strategies />}</Console>;
}

function summary(options: Record<string, string>): string {
  const texts = Object.entries(options).map(([name, value]) => `${name}: ${VALUES[value] ?? value}`);
  return texts.join(", ") || "No options";
}

function Strategies() {
  const refresh = useRefresh("strategies");
  const [page, setPage] = useState(1);
  const strategies = useQuery({ queryKey: ["strategies", page], queryFn: () => api.strategies(page) });
  return (
    <>
      <h1 className="text-xl font-semibold">Strategies</h1>
      <p className="text-sm text-muted-foreground">
        A strategy sets client options on devices. One strategy applies to a device as a whole: its own, else the one of
        its owner, else the one of its device group. Only clients with ProteoDesk support ask for it.
      </p>
      <TextForm label="New strategy name" action="Add strategy" send={api.createStrategy} onSent={refresh} />
      <ErrorMessage error={strategies.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Revision</TableHead>
            <TableHead>Options</TableHead>
            <TableHead>Actions</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {strategies.data?.items.map((strategy) => (
            <TableRow key={strategy.id}>
              <TableCell className="font-medium">{strategy.name}</TableCell>
              <TableCell>{strategy.revision}</TableCell>
              <TableCell className="break-words whitespace-normal">{summary(strategy.options)}</TableCell>
              <TableCell>
                <Panel
                  title={strategy.name}
                  description="An option that is not listed keeps the setting of the device."
                  trigger={
                    <Button variant="outline" size="sm" aria-label={`Open: ${strategy.name}`}>
                      Open
                    </Button>
                  }
                >
                  <StrategyDetails strategy={strategy} />
                </Panel>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={strategies} noun="strategies" onPage={setPage} />
    </>
  );
}

function StrategyDetails({ strategy }: { strategy: Strategy }) {
  const refresh = useRefresh("strategies");
  return (
    <>
      <TextForm
        label="Strategy name"
        action="Rename"
        initial={strategy.name}
        send={(name) => api.changeStrategy(strategy.id, { name, options: strategy.options })}
        onSent={refresh}
      />
      {/* A new revision starts the form again, so that nobody saves over a change they have not seen. */}
      <Options key={strategy.revision} strategy={strategy} />
      <Revisions strategy={strategy} />
      <Delete
        noun="strategy"
        name={strategy.name}
        effect="A strategy that is still assigned cannot be deleted."
        send={async () => {
          await api.deleteStrategy(strategy.id);
          await refresh();
        }}
      />
    </>
  );
}

function Options({ strategy }: { strategy: Strategy }) {
  const refresh = useRefresh("strategies");
  const known = useQuery({ queryKey: ["strategy-options"], queryFn: api.strategyOptions });
  const [options, setOptions] = useState(strategy.options);
  const save = useMutation({
    mutationFn: () => api.changeStrategy(strategy.id, { name: strategy.name, options }),
    onSuccess: refresh,
  });
  const set = (name: string, value: string) => setOptions({ ...options, [name]: value });
  const isSet = ({ name }: Option) => name in options;
  return (
    <form
      noValidate
      className="grid gap-3 rounded-md border p-3"
      onSubmit={(event) => {
        event.preventDefault();
        save.mutate();
      }}
    >
      {known.data?.filter(isSet).map((option) => (
        <div key={option.name} className="flex items-start justify-between gap-2">
          <OptionValue
            option={option}
            value={options[option.name] ?? ""}
            onChange={(value) => set(option.name, value)}
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="mt-6"
            aria-label={`Remove: ${option.name}`}
            onClick={() =>
              setOptions(Object.fromEntries(Object.entries(options).filter(([name]) => name !== option.name)))
            }
          >
            Remove
          </Button>
        </div>
      ))}
      <Select
        label="Add an option"
        value=""
        disabled={!known.data}
        onChange={({ target }) => {
          const option = known.data?.find(({ name }) => name === target.value);
          set(target.value, option?.values?.[0] ?? option?.min?.toString() ?? "");
        }}
      >
        <option value="">Choose</option>
        {known.data
          ?.filter((option) => !isSet(option))
          .map(({ name }) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
      </Select>
      <ErrorMessage error={known.error ?? save.error} />
      <Button type="submit" className="justify-self-start" disabled={save.isPending || !known.data}>
        Save options
      </Button>
    </form>
  );
}

type OptionValueProps = { option: Option; value: string; onChange: (value: string) => void };

function OptionValue({ option: { name, values, min, max }, value, onChange }: OptionValueProps) {
  if (values) {
    return (
      <Select label={name} value={value} onChange={({ target }) => onChange(target.value)}>
        {values.map((choice) => (
          <option key={choice} value={choice}>
            {VALUES[choice] ?? choice}
          </option>
        ))}
      </Select>
    );
  }
  const hint = max === undefined ? undefined : `${min} to ${max}`;
  return <Field label={name} hint={hint} value={value} onChange={({ target }) => onChange(target.value)} />;
}

function Revisions({ strategy }: { strategy: Strategy }) {
  const refresh = useRefresh("strategies");
  const [page, setPage] = useState(1);
  const revisions = useQuery({
    queryKey: ["strategies", strategy.id, "revisions", page],
    queryFn: () => api.revisions(strategy.id, page),
  });
  const rollBack = useMutation({
    mutationFn: (revision: number) => api.rollBack(strategy.id, revision),
    onSuccess: refresh,
  });
  return (
    <section aria-label="Revisions" className="grid gap-2">
      <h3 className="text-sm font-medium">Revisions</h3>
      <ErrorMessage error={rollBack.error ?? revisions.error} />
      <ul className="grid gap-2">
        {revisions.data?.items.map(({ revision, options, copied_from, created_by, created_at }) => (
          <li key={revision} className="flex items-start justify-between gap-2 text-sm">
            <span className="min-w-0 break-words">
              Revision {revision}
              {copied_from !== null && `, a copy of ${copied_from}`}, {localTime(created_at)}, {created_by}.{" "}
              {summary(options)}
            </span>
            {revision !== strategy.revision && (
              <Button
                variant="outline"
                size="sm"
                disabled={rollBack.isPending}
                aria-label={`Use again: revision ${revision}`}
                onClick={() => rollBack.mutate(revision)}
              >
                Use again
              </Button>
            )}
          </li>
        ))}
      </ul>
      <Pager page={page} list={revisions} noun="revisions" onPage={setPage} />
    </section>
  );
}
