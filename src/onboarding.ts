import { useCallback, useEffect, useRef, useState } from "react";
import { onboardingStatus, updateOnboarding } from "./api";
import type { OnboardingAction, OnboardingStatus, OnboardingTip } from "./types";

/** Serialize reads and writes so a late refresh cannot undo a dismissed guide. */
export function useOnboarding(enabled: boolean) {
  const [status, setStatus] = useState<OnboardingStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const locallySkipped = useRef(false);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);

  const request = useCallback((action?: OnboardingAction) => {
    if (action?.type === "skip") {
      locallySkipped.current = true;
      setStatus(current => current ? { ...current, progress: { ...current.progress, mode: "skipped" } } : current);
    } else if (action?.type === "replay" || action?.type === "start") {
      locallySkipped.current = false;
    }
    const run = async () => {
      if (action && mounted.current) setBusy(true);
      try {
        const next = await (action ? updateOnboarding(action) : onboardingStatus());
        if (mounted.current) {
          setStatus(locallySkipped.current ? { ...next, progress: { ...next.progress, mode: "skipped" } } : next);
          setError(null);
        }
        return next;
      } catch (e) {
        if (mounted.current) setError("Getting-started progress couldn’t be saved. You can keep using Burrow and retry from Help.");
        throw e;
      } finally { if (action && mounted.current) setBusy(false); }
    };
    const pending = queue.current.then(run, run);
    queue.current = pending.catch(() => {});
    return pending;
  }, []);

  const refresh = useCallback(() => request().catch(() => null), [request]);
  const act = useCallback((action: OnboardingAction) => request(action).catch(() => null), [request]);
  useEffect(() => { if (enabled) void refresh(); }, [enabled, refresh]);
  const dismissTip = useCallback((tip: OnboardingTip) => { void act({ type: "dismissTip", tip }); }, [act]);
  const tipsEnabled = status?.progress.mode === "active" || status?.progress.mode === "complete";
  const canShowTip = (tip: OnboardingTip) => tipsEnabled && !status?.progress.dismissedTips.includes(tip);
  return { status, error, busy, refresh, act, dismissTip, canShowTip };
}
