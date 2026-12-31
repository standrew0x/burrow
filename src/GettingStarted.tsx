import { useEffect, useRef } from "react";
import type { ReactNode } from "react";
import { DialogHeader, Icon, Modal } from "./ui";
import type { OnboardingStatus, OnboardingTip } from "./types";
import colour from "../assets/onboarding/colour.png";
import layout from "../assets/onboarding/layout.png";
import light from "../assets/onboarding/light.png";
import "./Onboarding.css";

interface Props {
  status: OnboardingStatus | null;
  error: string | null;
  busy: boolean;
  blocked: boolean;
  importing: boolean;
  onStart: () => void;
  onSkip: () => void;
  onFinish: () => void;
  onRetry: () => void;
  onFiles: () => void;
  onLink: () => void;
  onExamples: () => void;
  onBoard: () => void;
  onView: () => void;
  onX: () => void;
  onOpenboard: () => void;
}

export function Onboarding(props: Props) {
  const { status, error, busy, blocked, importing } = props;
  const panel = useRef<HTMLElement>(null);
  const previousMode = useRef(status?.progress.mode);
  useEffect(() => {
    if (previousMode.current === "welcome" && status?.progress.mode === "active") panel.current?.focus();
    previousMode.current = status?.progress.mode;
  }, [status?.progress.mode]);
  if (!status || status.progress.mode === "skipped" || status.progress.mode === "complete") {
    return error ? <div className="guideError" role="alert"><span>{error}</span><button className="button" onClick={props.onRetry}>Retry</button></div> : null;
  }
  if (status.progress.mode === "welcome") {
    if (blocked) return null;
    return <Modal label="Welcome to Burrow" className="dialog welcome" onClose={props.onSkip}>
      <DialogHeader title="Welcome to Burrow" onClose={props.onSkip} />
      <div className="welcome__body">
        <div className="welcome__studies" aria-label="Example colour, layout and light references">
          <img src={colour} alt="Warm colour composition" /><img src={layout} alt="Editorial layout study" /><img src={light} alt="Light and form study" />
        </div>
        <h3>Keep an idea. Make it a collection.</h3>
        <p>Save images, videos and links, then bring them together on boards for your next project.</p>
        <p className="welcome__local"><Icon name="folder" size={16} /> Your library stays on this PC. No Burrow account needed.</p>
        <ol className="welcome__path"><li>Save a reference</li><li>Make a board</li><li>Open it and explore</li></ol>
        {error && <p className="inlineError" role="alert">{error}</p>}
      </div>
      <div className="dialog__actions welcome__actions">
        <button className="button button--quiet" onClick={props.onSkip}>Skip for now</button>
        <button className="button button--primary" data-autofocus disabled={busy} onClick={props.onStart}>{busy ? "Starting…" : "Get started"}<Icon name="right" size={16} /></button>
      </div>
      <p className="welcome__replay">You can return anytime from Help → Getting started.</p>
    </Modal>;
  }
  const steps = [status.hasReferences, status.hasBoardReferences, status.progress.viewedReference];
  const finished = steps.every(Boolean);
  const count = steps.filter(Boolean).length;
  return <section ref={panel} tabIndex={-1} className="gettingStarted" aria-label="Getting started">
    <div className="gettingStarted__heading"><div><h2>{finished ? "Your first collection is ready" : "Make yourself at home"}</h2><span aria-live="polite" aria-atomic="true">{count} of 3 done</span></div>
      <button type="button" className="iconButton" aria-label="Dismiss getting started" title="Skip guide" onClick={props.onSkip}><Icon name="close" size={16} /></button>
    </div>
    <ol className="gettingStarted__steps">
      <GuideStep done={steps[0]} title="Save a reference" description="Drop your files here, or paste a link. Vimeo, Instagram and Behance projects work too. You can also try three small examples.">
        <button className="button" disabled={busy || importing} onClick={props.onFiles}><Icon name="plus" size={15} />Add files</button>
        <button className="button" disabled={busy || importing} onClick={props.onLink}>Paste a link</button>
        <button className="button button--quiet" disabled={busy || importing} onClick={props.onExamples}>{importing ? "Adding examples…" : "Try examples"}</button>
      </GuideStep>
      <GuideStep done={steps[1]} title="Make a board" description="Name a collection. We’ll add your selected reference, or your newest one.">
        <button className="button" disabled={busy || !steps[0]} onClick={props.onBoard}><Icon name="folder" size={15} />Create a board</button>
      </GuideStep>
      <GuideStep done={steps[2]} title="Take a closer look" description="Open a reference to view it larger. Arrow keys move through your collection.">
        <button className="button" disabled={busy || !steps[0]} onClick={props.onView}>Open a reference<Icon name="right" size={15} /></button>
      </GuideStep>
    </ol>
    {finished && <div className="gettingStarted__connections">
      <div><h3>Bring more references along</h3><p>Optional connections. You can set these up anytime.</p></div>
      <div className="gettingStarted__connection"><Icon name="x" size={18} /><div><strong>X bookmarks</strong><p>Linked previews stream videos. Downloaded originals work offline, with videos sorted into folders by month.</p></div><button className="button" onClick={props.onX}>Set up X</button></div>
      <div className="gettingStarted__connection"><Icon name="external" size={18} /><div><strong>Openboard</strong><p>Send references to a board, or browse this library from inside Openboard. Connect once for both.</p></div><button className="button" onClick={props.onOpenboard}>Connect Openboard</button></div>
    </div>}
    {error && <p className="inlineError" role="alert">{error}</p>}
    <div className="gettingStarted__footer"><span>{finished ? "Keep collecting. Drag boards in the sidebar to reorder them, or right-click one for more." : "Examples are optional and stay in your library until you remove them."}</span>
      {finished ? <button className="button button--primary" disabled={busy} onClick={props.onFinish}>Finish guide<Icon name="check" size={15} /></button>
        : <button className="button button--quiet" onClick={props.onSkip}>I’ll explore on my own</button>}
    </div>
  </section>;
}

function GuideStep({ done, title, description, children }: { done: boolean; title: string; description: string; children: ReactNode }) {
  return <li className={`guideStep${done ? " guideStep--done" : ""}`}>
    <span className="guideStep__status" aria-label={done ? "Done" : "Not done"}>{done && <Icon name="check" size={14} />}</span>
    <div className="guideStep__body"><h3>{title}</h3>{!done && <><p>{description}</p><div className="guideStep__actions">{children}</div></>}</div>
  </li>;
}

export function FeatureHint({ tip, children, onDismiss }: { tip: OnboardingTip; children: ReactNode; onDismiss: (tip: OnboardingTip) => void }) {
  return <aside className="featureHint" aria-label={`${tip} tip`}><Icon name="help" size={16} /><p>{children}</p><button type="button" className="button button--quiet" onClick={() => onDismiss(tip)}>Got it</button></aside>;
}
