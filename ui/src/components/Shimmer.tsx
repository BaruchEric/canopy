import type { ReactNode } from "react";

/**
 * Words for an agent at work ("thinking…") with a light running along them.
 * The light is a copy of the words in ink, inside a soft band that the
 * compositor slides across while the copy slides back by the same amount,
 * so the words hold still and the page paints nothing a frame. A box over
 * the words clips the band, so a scrolling box around them never grows. A sweep of
 * the text's own background, which this replaces, repainted the whole board
 * sixty times a second for as long as an agent worked (2026-12-01). The
 * copy is hidden from assistive tech, and with reduced motion it is not shown.
 */
export function Shimmer({ className, children }: { className?: string; children: ReactNode }) {
  return (
    <span className={className ? `shimmer ${className}` : "shimmer"}>
      {children}
      <span className="shimmer-band" aria-hidden="true">
        <span className="shimmer-light">
          <span className="shimmer-ink">{children}</span>
        </span>
      </span>
    </span>
  );
}
