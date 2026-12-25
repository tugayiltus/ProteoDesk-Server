"use client";

import { useQuery } from "@tanstack/react-query";
import { useFieldArray, useFormContext } from "react-hook-form";
import { z } from "zod";

import { Field, Select, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";

export const GROUPS = z.array(
  z.object({ name: required("group"), user_group_id: z.string().min(1, "Choose a user group") }),
);

type GroupMappingProps = { label: string; hint: string; when: string };

/** Which groups elsewhere give membership in which user groups. It belongs in a form with the value `groups`. */
export function GroupMapping({ label, hint, when }: GroupMappingProps) {
  const userGroups = useQuery({ queryKey: ["user-groups", "all"], queryFn: api.allUserGroups });
  const { register, control, formState } = useFormContext<{ groups: z.infer<typeof GROUPS> }>();
  const groups = useFieldArray({ control, name: "groups" });
  const { errors } = formState;
  return (
    <fieldset className="grid gap-3">
      <legend className="mb-1 text-sm font-medium">Groups</legend>
      <p className="text-sm text-muted-foreground">
        {when}, membership in these user groups follows the groups there. Other user groups stay as they are.
      </p>
      {groups.fields.map((group, index) => (
        <div key={group.id} className="grid gap-2 rounded-md border p-3">
          <Field
            label={label}
            hint={hint}
            autoComplete="off"
            {...register(`groups.${index}.name`)}
            error={errors.groups?.[index]?.name}
          />
          <Select label="User group" {...register(`groups.${index}.user_group_id`)}>
            <option value="">Choose a group</option>
            {userGroups.data?.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
          {errors.groups?.[index]?.user_group_id && (
            <p role="alert" className="text-sm text-destructive">
              {errors.groups[index].user_group_id.message}
            </p>
          )}
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="justify-self-start"
            aria-label={`Remove group ${index + 1}`}
            onClick={() => groups.remove(index)}
          >
            Remove
          </Button>
        </div>
      ))}
      <Button
        type="button"
        variant="outline"
        size="sm"
        className="justify-self-start"
        onClick={() => groups.append({ name: "", user_group_id: "" })}
      >
        Add group
      </Button>
      <ErrorMessage error={userGroups.error} />
    </fieldset>
  );
}
