"use client";

import type { ReactNode } from "react";

import { Field } from "@/components/form";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

type SecretDialogProps = {
  title: string;
  label: string;
  secret: string | undefined;
  onClose: () => void;
  children: ReactNode;
};

/** Shows a new secret once, ready to copy. */
export function SecretDialog({ title, label, secret, onClose, children }: SecretDialogProps) {
  return (
    <Dialog open={secret !== undefined} onOpenChange={onClose}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{children}</DialogDescription>
        </DialogHeader>
        <Field label={label} readOnly value={secret ?? ""} onFocus={(event) => event.target.select()} />
      </DialogContent>
    </Dialog>
  );
}
