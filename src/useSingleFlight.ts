import { useCallback, useRef, useState } from "react";

// One shared in-flight guard: a long-running control (a toggle, an update
// check) that must ignore a second activation while one is in flight. Two
// racing chains would clobber each other's status and re-apply against
// half-settled state, so the second call is a no-op and the in-flight flag
// drives any disabled/hint UI. Every control using this hook shares one
// protocol instead of re-writing the guard per button (the second bespoke
// re-implementation was one commit away).
export function useSingleFlight(): [
  boolean,
  (work: () => Promise<void>) => Promise<void>,
] {
  const pending = useRef(false);
  const [inFlight, setInFlight] = useState(false);
  const run = useCallback(async (work: () => Promise<void>) => {
    if (pending.current) return;
    pending.current = true;
    setInFlight(true);
    try {
      await work();
    } finally {
      pending.current = false;
      setInFlight(false);
    }
  }, []);
  return [inFlight, run];
}
