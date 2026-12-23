import { CircleAlert } from "lucide-react";

import { Alert, AlertDescription } from "@/components/ui/alert";

export function ErrorMessage({ error }: { error: Error | null }) {
  return (
    error && (
      <Alert variant="destructive">
        <CircleAlert aria-hidden />
        <AlertDescription>{error.message}</AlertDescription>
      </Alert>
    )
  );
}
