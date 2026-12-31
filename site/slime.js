// Slime for the top of a page: a slow wave along the bottom edge, and a drip
// that forms where the wave swells past a set height, falls once and is gone.
//
// Use: <div data-slime></div> with a size set in CSS. The colour comes from
// the CSS variable --goo, so it follows the theme.

const SVG_NS = "http://www.w3.org/2000/svg";

/** Pixels between the points the wave edge is drawn through. */
const STEP = 14;
/** The wave hangs this far below the top on average, in pixels. */
const WAVE_BASE = 18;
/** Three slow swells of different lengths, so the edge never repeats exactly. */
const SWELLS = [
  { height: 8, length: 170, speed: 0.5 },
  { height: 5, length: 67, speed: -0.33 },
  { height: 4, length: 311, speed: 0.21 },
];
/** A drip may form only where the wave hangs at least this low, in pixels. */
const DRIP_HEIGHT = 27;
/** Shortest and longest wait between two drips, in milliseconds. */
const DRIP_WAIT = [1400, 5200];
/** Shortest and longest drip stem, in pixels. */
const DRIP_LENGTH = [26, 64];
/** Smallest and largest drop radius, in pixels. */
const DRIP_RADIUS = [6.5, 10];
/** How long a drip stretches before its drop lets go, in milliseconds. */
const DRIP_STRETCH = [1500, 2600];
/** Drips closer together than this would merge into a blob, in pixels. */
const DRIP_SPACING = 110;
const MAX_DRIPS = 3;
/** Fall acceleration of a released drop, in pixels per second squared. */
const GRAVITY = 380;
/** Seconds the stem takes to pull back after the drop lets go. */
const RETRACT_SECONDS = 0.45;

let instanceCount = 0;

/**
 * Returns a random number between two bounds.
 * @param {number[]} range The lower and upper bound.
 * @returns {number} A value from range[0] up to range[1].
 */
function randomBetween(range) {
  return range[0] + Math.random() * (range[1] - range[0]);
}

/**
 * Creates an SVG element with attributes.
 * @param {string} name The element name.
 * @param {Record<string, string | number>} attributes Attributes to set.
 * @returns {SVGElement} The new element.
 */
function svgElement(name, attributes) {
  const element = document.createElementNS(SVG_NS, name);
  for (const [key, value] of Object.entries(attributes)) {
    element.setAttribute(key, String(value));
  }
  return element;
}

/** One slime strip, drawn into a host element. */
class Slime {
  /**
   * @param {HTMLElement} host The element the slime fills.
   */
  constructor(host) {
    this.host = host;
    this.width = 0;
    this.height = 0;
    this.drips = [];
    this.nextDripAt = 0;
    this.isOnScreen = true;
    this.frameRequest = 0;
    this.isReducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    this.frame = this.frame.bind(this);
    this.build();
    this.measure();
    this.watch();
    this.start();
  }

  /** Creates the SVG: a merge filter, the wave body and a group for drips. */
  build() {
    instanceCount += 1;
    const filterId = `slime-merge-${instanceCount}`;
    this.svg = svgElement("svg", { "aria-hidden": "true" });
    this.svg.style.cssText = "display:block;width:100%;height:100%;fill:var(--goo,#b6ff3c);stroke:var(--goo,#b6ff3c)";

    // Blur then sharpen the alpha: shapes that touch flow into one another.
    this.filter = svgElement("filter", { id: filterId, filterUnits: "userSpaceOnUse" });
    this.filter.append(
      svgElement("feGaussianBlur", { in: "SourceGraphic", stdDeviation: 5, result: "blur" }),
      svgElement("feColorMatrix", { in: "blur", values: "1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 20 -8" }),
    );
    const defs = svgElement("defs", {});
    defs.append(this.filter);

    this.body = svgElement("path", { stroke: "none" });
    this.dripGroup = svgElement("g", {});
    const merged = svgElement("g", { filter: `url(#${filterId})` });
    merged.append(this.body, this.dripGroup);

    this.svg.append(defs, merged);
    this.host.replaceChildren(this.svg);
  }

  /** Matches the drawing to the host's size, one unit per pixel, so drops stay round. */
  measure() {
    this.width = Math.max(1, this.host.clientWidth);
    this.height = Math.max(1, this.host.clientHeight);
    this.svg.setAttribute("viewBox", `0 0 ${this.width} ${this.height}`);
    this.filter.setAttribute("x", "-40");
    this.filter.setAttribute("y", "-40");
    this.filter.setAttribute("width", String(this.width + 80));
    this.filter.setAttribute("height", String(this.height + 80));
  }

  /** Follows size changes, and stops drawing while the strip is scrolled away. */
  watch() {
    const resizeObserver = new ResizeObserver(() => {
      this.measure();
      if (this.isReducedMotion) {
        this.drawWave(0);
      }
    });
    resizeObserver.observe(this.host);

    const visibilityObserver = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        this.isOnScreen = entry.isIntersecting;
      }
      this.start();
    });
    visibilityObserver.observe(this.host);

    document.addEventListener("visibilitychange", () => {
      this.start();
    });
  }

  /** Starts the animation loop if it should run and is not running. */
  start() {
    if (this.isReducedMotion) {
      this.drawWave(0);
      return;
    }
    if (this.frameRequest !== 0 || !this.isOnScreen || document.hidden) {
      return;
    }
    this.frameRequest = requestAnimationFrame(this.frame);
  }

  /**
   * Draws one frame and asks for the next.
   * @param {number} now Milliseconds from the browser's frame clock.
   */
  frame(now) {
    this.frameRequest = 0;
    const seconds = now / 1000;
    const crests = this.drawWave(seconds);
    this.maybeStartDrip(now, crests);
    this.drawDrips(now, seconds);
    this.start();
  }

  /**
   * How far below the top the wave edge hangs at one point.
   * @param {number} x Horizontal position in pixels.
   * @param {number} seconds The animation time.
   * @returns {number} The edge's vertical position in pixels.
   */
  edgeAt(x, seconds) {
    let y = WAVE_BASE;
    for (const swell of SWELLS) {
      y += swell.height * Math.sin(x / swell.length + seconds * swell.speed);
    }
    return y;
  }

  /**
   * Draws the wave body.
   * @param {number} seconds The animation time.
   * @returns {number[]} The positions where the wave peaks past the drip height.
   */
  drawWave(seconds) {
    const crests = [];
    const right = this.width + 30;
    let path = `M-30 -30H${right}`;
    let previous = -Infinity;
    let beforePrevious = -Infinity;
    for (let x = right; x >= -30; x -= STEP) {
      const y = this.edgeAt(x, seconds);
      path += `L${x} ${y.toFixed(1)}`;
      // The point before this one is a peak if it hangs lower than both neighbours.
      const isPeak = previous >= DRIP_HEIGHT && previous > beforePrevious && previous >= y;
      if (isPeak) {
        crests.push(x + STEP);
      }
      beforePrevious = previous;
      previous = y;
    }
    this.body.setAttribute("d", `${path}Z`);
    return crests;
  }

  /**
   * Starts a drip at a random high point of the wave, when one is due.
   * @param {number} now Milliseconds from the frame clock.
   * @param {number[]} crests Positions where the wave is past the drip height.
   */
  maybeStartDrip(now, crests) {
    if (this.nextDripAt === 0) {
      this.nextDripAt = now + randomBetween(DRIP_WAIT) / 2;
      return;
    }
    if (now < this.nextDripAt || this.drips.length >= MAX_DRIPS) {
      return;
    }
    const free = crests.filter((x) => {
      return this.isClearOfDrips(x);
    });
    if (free.length === 0) {
      return;
    }
    const x = free[Math.floor(Math.random() * free.length)];
    this.drips.push(this.createDrip(x, now));
    this.nextDripAt = now + randomBetween(DRIP_WAIT);
  }

  /**
   * Whether a position is far enough from every drip in progress.
   * @param {number} x Horizontal position in pixels.
   * @returns {boolean} True when a new drip there would not merge with another.
   */
  isClearOfDrips(x) {
    const isInside = x > 12 && x < this.width - 12;
    if (!isInside) {
      return false;
    }
    for (const drip of this.drips) {
      if (Math.abs(drip.x - x) < DRIP_SPACING) {
        return false;
      }
    }
    return true;
  }

  /**
   * Creates a drip and its two shapes: a stem and the drop at its tip.
   * @param {number} x Where it hangs from.
   * @param {number} now Milliseconds from the frame clock.
   * @returns {object} The drip's state.
   */
  createDrip(x, now) {
    const radius = randomBetween(DRIP_RADIUS);
    const stem = svgElement("line", { "stroke-linecap": "round", "stroke-width": radius * 1.3 });
    const drop = svgElement("circle", { stroke: "none" });
    this.dripGroup.append(stem, drop);
    return {
      x,
      radius,
      stem,
      drop,
      startedAt: now,
      stretchFor: randomBetween(DRIP_STRETCH),
      length: Math.min(randomBetween(DRIP_LENGTH), this.height * 0.45),
      releasedFrom: 0,
    };
  }

  /**
   * Moves every drip on and removes the ones that have fallen out of view.
   * @param {number} now Milliseconds from the frame clock.
   * @param {number} seconds The animation time.
   */
  drawDrips(now, seconds) {
    const remaining = [];
    for (const drip of this.drips) {
      const isDone = this.drawDrip(drip, now, seconds);
      if (isDone) {
        drip.stem.remove();
        drip.drop.remove();
      } else {
        remaining.push(drip);
      }
    }
    this.drips = remaining;
  }

  /**
   * Draws one drip: it stretches from the wave, then its drop lets go and falls.
   * @param {object} drip The drip's state.
   * @param {number} now Milliseconds from the frame clock.
   * @param {number} seconds The animation time.
   * @returns {boolean} True once the drop has left the strip.
   */
  drawDrip(drip, now, seconds) {
    const top = this.edgeAt(drip.x, seconds);
    const age = now - drip.startedAt;
    let stemLength = 0;
    let dropY = 0;
    let dropRadius = drip.radius;

    if (age < drip.stretchFor) {
      // Slow at first, faster as the weight gathers.
      const progress = (age / drip.stretchFor) ** 2;
      stemLength = drip.length * progress;
      dropY = top + stemLength;
      dropRadius = drip.radius * (0.55 + 0.45 * progress);
    } else {
      if (drip.releasedFrom === 0) {
        drip.releasedFrom = top + drip.length;
      }
      const fallSeconds = (age - drip.stretchFor) / 1000;
      dropY = drip.releasedFrom + 0.5 * GRAVITY * fallSeconds ** 2;
      stemLength = drip.length * Math.max(0, 1 - fallSeconds / RETRACT_SECONDS);
      const fallen = (dropY - drip.releasedFrom) / Math.max(1, this.height - drip.releasedFrom);
      dropRadius = drip.radius * Math.max(0.35, 1 - 0.6 * fallen);
    }

    drip.stem.setAttribute("x1", String(drip.x));
    drip.stem.setAttribute("x2", String(drip.x));
    drip.stem.setAttribute("y1", (top - 8).toFixed(1));
    drip.stem.setAttribute("y2", (top + stemLength).toFixed(1));
    drip.drop.setAttribute("cx", String(drip.x));
    drip.drop.setAttribute("cy", dropY.toFixed(1));
    drip.drop.setAttribute("r", dropRadius.toFixed(1));
    return dropY - dropRadius > this.height + 20;
  }
}

/** Starts a slime strip in every element marked with data-slime. */
function startAll() {
  for (const host of document.querySelectorAll("[data-slime]")) {
    new Slime(host);
  }
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", startAll);
} else {
  startAll();
}
