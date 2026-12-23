import { useMutation, useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";

import { Panel } from "@/components/console";
import { Select } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type DeviceStrategy, type StrategyTarget } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

/** Opens the strategy of an account or a device from its row in a list. */
export function StrategyPanel({ name, children }: { name: string; children: ReactNode }) {
  return (
    <Panel
      title={`Strategy of ${name}`}
      description="A device takes its own strategy, else the one of its owner, else the one of its device group."
      trigger={
        <Button variant="outline" size="sm" aria-label={`Strategy: ${name}`}>
          Strategy
        </Button>
      }
    >
      {children}
    </Panel>
  );
}

type ChoiceProps = { target: StrategyTarget; assigned: string | undefined; ready: boolean };

function StrategyChoice({ target, assigned, ready }: ChoiceProps) {
  const refresh = useRefresh("assigned-strategy", "device-strategy");
  const strategies = useQuery({ queryKey: ["strategies", "all"], queryFn: api.allStrategies });
  const assign = useMutation({
    mutationFn: (strategy: string | null) => api.assignStrategy(target, strategy),
    onSettled: refresh,
  });
  return (
    <>
      <Select
        label="Assigned strategy"
        value={assigned ?? ""}
        disabled={!ready || !strategies.data || assign.isPending}
        onChange={(event) => assign.mutate(event.target.value || null)}
      >
        <option value="">None</option>
        {strategies.data?.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <ErrorMessage error={assign.error ?? strategies.error} />
    </>
  );
}

/** The strategy of an account or a device group. */
export function AssignedStrategy({ target }: { target: StrategyTarget }) {
  const assigned = useQuery({
    queryKey: ["assigned-strategy", target],
    queryFn: () => api.assignedStrategy(target),
  });
  return (
    <>
      <StrategyChoice target={target} assigned={assigned.data?.id} ready={assigned.isSuccess} />
      <ErrorMessage error={assigned.error} />
    </>
  );
}

const SOURCES = { device: "this device", user: "its owner", device_group: "its device group" };

function deliveryText({ strategy, delivery, current }: DeviceStrategy): string | undefined {
  if (!delivery) {
    return strategy ? "Not supported by this client, or it has not asked yet." : undefined;
  }
  if (!current) {
    return "The device has not asked for the last change yet.";
  }
  if (delivery.applied_revision !== delivery.revision || !delivery.applied_at) {
    return `Sent on ${localTime(delivery.offered_at)}. The device has not reported the result yet.`;
  }
  const applied = `The device reported it as applied on ${localTime(delivery.applied_at)}`;
  return delivery.rejected.length > 0 ? `${applied}, except: ${delivery.rejected.join(", ")}.` : `${applied}.`;
}

/** The strategy of a device, what applies in the end and how far the device got. */
export function StrategyOfDevice({ id }: { id: string }) {
  const shown = useQuery({ queryKey: ["device-strategy", id], queryFn: () => api.deviceStrategy(id) });
  const { strategy, source } = shown.data ?? {};
  return (
    <>
      <StrategyChoice
        target={`devices/${id}`}
        assigned={source === "device" ? strategy?.id : undefined}
        ready={shown.isSuccess}
      />
      <ErrorMessage error={shown.error} />
      {shown.data && (
        <div role="status" className="grid gap-1 text-sm">
          <p>
            {strategy && source
              ? `${strategy.name}, revision ${strategy.revision}, applies. It comes from ${SOURCES[source]}.`
              : "No strategy applies."}
          </p>
          <p>{deliveryText(shown.data)}</p>
        </div>
      )}
    </>
  );
}
