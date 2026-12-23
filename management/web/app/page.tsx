"use client";

import { useQuery } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useEffect } from "react";

import { ErrorMessage } from "@/components/message";
import { api } from "@/lib/api";

export default function StartPage() {
  const router = useRouter();
  const { data: setupRequired, error } = useQuery({ queryKey: ["setup"], queryFn: api.setupRequired });
  useEffect(() => {
    if (setupRequired !== undefined) {
      router.replace(setupRequired ? "/setup" : "/users");
    }
  }, [router, setupRequired]);
  return (
    <main className="mx-auto max-w-md p-4">
      <h1 className="sr-only">ProteoDesk console</h1>
      {error ? <ErrorMessage error={error} /> : <p role="status">Loading</p>}
    </main>
  );
}
