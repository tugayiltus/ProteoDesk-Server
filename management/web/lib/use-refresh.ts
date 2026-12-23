import { useQueryClient } from "@tanstack/react-query";

/** Loads the named lists again after a change. */
export function useRefresh(...keys: string[]) {
  const queries = useQueryClient();
  const reload = async (key: string) => {
    // A first load that is still running would be kept, and its answer can be older than the change.
    await queries.cancelQueries({ queryKey: [key] });
    await queries.invalidateQueries({ queryKey: [key] });
  };
  return async () => {
    await Promise.all(keys.map(reload));
  };
}
