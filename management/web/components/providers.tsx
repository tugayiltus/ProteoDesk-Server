"use client";

import { MutationCache, QueryCache, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";

import { ApiError } from "@/lib/api";

const MAX_RETRIES = 2;

function createClient() {
  // Any refused request means the session may be over. Reading it again tells, and the page reacts to that.
  const checkSession = (error: Error) => {
    if (error instanceof ApiError && error.status === 401) {
      void client.invalidateQueries({ queryKey: ["session"] });
    }
  };
  const client: QueryClient = new QueryClient({
    queryCache: new QueryCache({
      onError: (error, query) => {
        if (query.queryKey[0] !== "session") {
          checkSession(error);
        }
      },
    }),
    mutationCache: new MutationCache({ onError: checkSession }),
    // An answer from the API is final. Only a missing answer is worth another try.
    defaultOptions: { queries: { retry: (count, error) => !(error instanceof ApiError) && count < MAX_RETRIES } },
  });
  return client;
}

export function Providers({ children }: { children: ReactNode }) {
  const [client] = useState(createClient);
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}
