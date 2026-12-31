// Visitor analytics for the SPECTRE site, behind a consent banner.
//
// Nothing here runs until POSTHOG_KEY is filled in. With a key, the visitor is
// asked once; PostHog is loaded only after they allow it, and never after
// "No thanks". The choice is kept in localStorage under "spectre-consent".
//
// Use: <script src="analytics.js" defer></script> on every page.

/** The PostHog project key. Empty switches the whole script off, banner included. */
const POSTHOG_KEY = "phc_wAWWq7d7pVmJZ92c59q44wJbMjePkgYqE8J6Sg8kgFch";
/** PostHog US cloud. */
const POSTHOG_HOST = "https://us.i.posthog.com";

// The rest is wrapped so its names cannot collide with slime.js: both are
// plain scripts and share one global scope.
(() => {
  const CONSENT_STORAGE_KEY = "spectre-consent";
  const GRANTED = "granted";
  const DENIED = "denied";
  const BANNER_ID = "spectre-consent-banner";
  const STYLE_ID = "spectre-consent-style";
  /** Fired on document when the choice changes, so a page can show the current one. */
  const CHANGE_EVENT = "spectre-consent-change";
  /** How often the section in view is sampled for section_time, in milliseconds. */
  const SAMPLE_MS = 1000;
  /** A gap longer than this between samples means the tab slept; it is not reading time. */
  const LONGEST_SAMPLE_MS = 3000;
  /** A click that navigates away would cancel a normal request, so these go out as beacons. */
  const LEAVING_OPTIONS = { transport: "sendBeacon", send_instantly: true };

  const BANNER_CSS = `
    .spectre-consent {
      position: fixed; left: 16px; right: 16px; bottom: 16px; z-index: 50;
      width: fit-content; max-width: min(760px, calc(100% - 32px)); margin-inline: auto;
      display: flex; flex-wrap: wrap; align-items: center; gap: 12px 20px;
      padding: 14px 18px; border: 1px solid var(--line); border-radius: 14px;
      background: var(--panel); color: var(--ink); box-shadow: 0 18px 50px var(--shadow);
      font: 0.93rem/1.5 var(--sans);
    }
    .spectre-consent p { margin: 0; flex: 1 1 320px; color: var(--dim); }
    .spectre-consent b { color: var(--ink); font-weight: 650; }
    .spectre-consent a { color: var(--lime-ink); }
    .spectre-consent a:hover { color: var(--purple-ink); }
    .spectre-consent-actions { display: flex; gap: 10px; }
    .spectre-consent button {
      min-width: 112px; padding: 9px 18px; border-radius: 10px; cursor: pointer;
      border: 1px solid var(--line); background: var(--raised); color: var(--ink);
      font: inherit; font-weight: 650;
    }
    .spectre-consent button:hover { border-color: var(--purple); }
    @media (max-width: 480px) {
      .spectre-consent-actions { width: 100%; }
      .spectre-consent button { flex: 1; }
    }
  `;

  /** The choice for this visit when storage is blocked and cannot hold it. */
  let unsavedChoice = null;
  let isPostHogLoaded = false;
  let isTrackingStarted = false;

  /** Milliseconds spent with each section as the most visible one, since the last send. */
  const sectionTime = new Map();
  /** Sections already reported as viewed on this page view. */
  const viewedSections = new Set();
  let sections = [];
  let lastSampleAt = 0;

  /**
   * Reads the visitor's saved choice.
   * @returns {string | null} "granted", "denied", or null when they have not chosen.
   */
  function readChoice() {
    let saved = unsavedChoice;
    try {
      saved = localStorage.getItem(CONSENT_STORAGE_KEY);
    } catch {
      // Storage blocked: the choice made on this page view still counts.
    }
    if (saved === GRANTED || saved === DENIED) {
      return saved;
    }
    return unsavedChoice;
  }

  /**
   * Saves the visitor's choice, or forgets it.
   * @param {string | null} choice "granted", "denied", or null to forget.
   */
  function saveChoice(choice) {
    unsavedChoice = choice;
    try {
      if (choice === null) {
        localStorage.removeItem(CONSENT_STORAGE_KEY);
      } else {
        localStorage.setItem(CONSENT_STORAGE_KEY, choice);
      }
    } catch {
      // Storage blocked: the choice lasts for this page view only.
    }
    document.dispatchEvent(new CustomEvent(CHANGE_EVENT, { detail: { choice } }));
  }

  /**
   * Whether events may be sent right now.
   * @returns {boolean} True when the visitor allowed analytics and PostHog is loaded.
   */
  function isCapturing() {
    return isPostHogLoaded && readChoice() === GRANTED;
  }

  /**
   * Sends one event to PostHog, if the visitor allowed it.
   * @param {string} eventName The event name.
   * @param {Record<string, string | number>} properties The event's properties.
   * @param {boolean} isLeaving True when the page is about to navigate away or hide.
   */
  function capture(eventName, properties, isLeaving) {
    if (!isCapturing()) {
      return;
    }
    if (isLeaving) {
      window.posthog.capture(eventName, properties, LEAVING_OPTIONS);
      return;
    }
    window.posthog.capture(eventName, properties);
  }

  /** Adds the banner's styles once. They use the page's theme tokens, so both themes work. */
  function injectStyle() {
    if (document.getElementById(STYLE_ID)) {
      return;
    }
    const style = document.createElement("style");
    style.id = STYLE_ID;
    style.textContent = BANNER_CSS;
    document.head.append(style);
  }

  /**
   * Builds one banner button. Both buttons share one look so neither choice is pushed.
   * @param {string} label The button text.
   * @param {string} choice The choice it records.
   * @returns {HTMLButtonElement} The button.
   */
  function createChoiceButton(label, choice) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = label;
    button.dataset.consentChoice = choice;
    button.addEventListener("click", handleChoiceClick);
    return button;
  }

  /**
   * Shows the consent banner, unless it is already up.
   * @returns {HTMLElement} The banner.
   */
  function showBanner() {
    const existing = document.getElementById(BANNER_ID);
    if (existing) {
      return existing;
    }
    injectStyle();

    const banner = document.createElement("div");
    banner.id = BANNER_ID;
    banner.className = "spectre-consent";
    banner.setAttribute("role", "region");
    banner.setAttribute("aria-label", "Analytics choice");

    const text = document.createElement("p");
    const question = document.createElement("b");
    question.textContent = "Can this site record how you use it?";
    const privacyLink = document.createElement("a");
    privacyLink.href = "privacy.html";
    privacyLink.textContent = "What is collected";
    text.append(
      question,
      " If you allow it, PostHog analytics record what you view and click here, with heatmaps and session replay. Nothing is recorded unless you allow it. ",
      privacyLink,
    );

    const actions = document.createElement("div");
    actions.className = "spectre-consent-actions";
    actions.append(createChoiceButton("No thanks", DENIED), createChoiceButton("Allow", GRANTED));

    banner.append(text, actions);
    // First in the page, so a keyboard reaches the choice before the rest of the page.
    document.body.prepend(banner);
    return banner;
  }

  /** Takes the banner away. */
  function hideBanner() {
    const banner = document.getElementById(BANNER_ID);
    if (banner) {
      banner.remove();
    }
  }

  /**
   * Records the choice made with a banner button.
   * @param {MouseEvent} event The click on "Allow" or "No thanks".
   */
  function handleChoiceClick(event) {
    const choice = event.currentTarget.dataset.consentChoice;
    saveChoice(choice);
    hideBanner();
    if (choice === GRANTED) {
      startAnalytics();
    }
  }

  /**
   * Forgets the choice and asks again. The privacy page's button calls this.
   */
  function resetConsent() {
    saveChoice(null);
    if (isPostHogLoaded) {
      // A loaded script cannot be unloaded, and session replay may be running.
      // A fresh page load without it is the only sure stop.
      window.location.reload();
      return;
    }
    const banner = showBanner();
    banner.querySelector("button").focus();
  }

  /**
   * Loads PostHog with its official HTML snippet. Called only after the visitor allows it.
   */
  function loadPostHog() {
    if (isPostHogLoaded) {
      return;
    }
    isPostHogLoaded = true;
    // PostHog's own loader, kept as published so it can be compared with the copy in the project settings.
    /* eslint-disable */
    !function(t,e){var o,n,p,r;e.__SV||(window.posthog&&window.posthog.__loaded)||(window.posthog=e,e._i=[],e.init=function(i,s,a){function g(t,e){var o=e.split(".");2==o.length&&(t=t[o[0]],e=o[1]),t[e]=function(){t.push([e].concat(Array.prototype.slice.call(arguments,0)))}}(p=t.createElement("script")).type="text/javascript",p.crossOrigin="anonymous",p.async=!0,p.src=s.api_host.replace(".i.posthog.com","-assets.i.posthog.com")+"/static/array.js",(r=t.getElementsByTagName("script")[0]).parentNode.insertBefore(p,r);var u=e;for(void 0!==a?u=e[a]=[]:a="posthog",u.people=u.people||[],u.toString=function(t){var e="posthog";return"posthog"!==a&&(e+="."+a),t||(e+=" (stub)"),e},u.people.toString=function(){return u.toString(1)+".people (stub)"},o="init capture register register_once register_for_session unregister unregister_for_session getFeatureFlag getFeatureFlagPayload isFeatureEnabled reloadFeatureFlags updateEarlyAccessFeatureEnrollment getEarlyAccessFeatures on onFeatureFlags onSurveysLoaded onSessionId getSurveys getActiveMatchingSurveys renderSurvey canRenderSurvey identify setPersonProperties group resetGroups setPersonPropertiesForFlags resetPersonPropertiesForFlags setGroupPropertiesForFlags resetGroupPropertiesForFlags reset get_distinct_id getGroups get_session_id get_session_replay_url alias set_config startSessionRecording stopSessionRecording sessionRecordingStarted captureException loadToolbar get_property getSessionProperty createPersonProfile opt_in_capturing opt_out_capturing has_opted_in_capturing has_opted_out_capturing clear_opt_in_out_capturing debug getPageViewId captureTraceFeedback captureTraceMetric".split(" "),n=0;n<o.length;n++)g(u,o[n]);e._i.push([i,s,a])},e.__SV=1)}(document,window.posthog||[]);
    /* eslint-enable */
    window.posthog.init(POSTHOG_KEY, {
      api_host: POSTHOG_HOST,
      defaults: "2026-08-30",
      person_profiles: "identified_only",
      enable_heatmaps: true,
    });
  }

  /** Loads PostHog and starts the site's own events. Runs once per page view. */
  function startAnalytics() {
    loadPostHog();
    if (isTrackingStarted) {
      return;
    }
    isTrackingStarted = true;
    document.addEventListener("click", handleClick);
    watchQuestions();
    watchTheme();
    watchSections();
  }

  /**
   * Names the part of the page an element sits in.
   * @param {Element} element Any element on the page.
   * @returns {string} A section id, "hero", "header", "footer", or "page".
   */
  function placeOf(element) {
    const place = element.closest(".hero, section[id], header, footer");
    if (!place) {
      return "page";
    }
    return sectionName(place);
  }

  /**
   * Names a section for the events.
   * @param {Element} section A section, the hero, the header or the footer.
   * @returns {string} Its id, or a fixed name where it has none.
   */
  function sectionName(section) {
    if (section.id) {
      return section.id;
    }
    if (section.classList.contains("hero")) {
      return "hero";
    }
    return section.tagName.toLowerCase();
  }

  /**
   * Routes a click on the page to the event it stands for.
   * @param {MouseEvent} event A click anywhere on the page.
   */
  function handleClick(event) {
    if (!(event.target instanceof Element)) {
      return;
    }
    const link = event.target.closest("a[href]");
    if (!link) {
      return;
    }
    if (link.hasAttribute("data-download")) {
      trackDownload(link);
      return;
    }
    if (isDocsLink(link)) {
      trackDocsLink(link);
    }
  }

  /**
   * Sends download_clicked for an installer link.
   * @param {HTMLAnchorElement} link The link that was clicked.
   */
  function trackDownload(link) {
    let location = link.dataset.phCaptureAttributeDownloadLocation;
    if (!location) {
      location = placeOf(link);
    }
    // Read at click time: the landing page points the link at the newest release after it loads.
    const fileName = new URL(link.href).pathname.split("/").pop();
    capture("download_clicked", { location, file_name: fileName }, true);
  }

  /**
   * Whether a link leads to the docs page.
   * @param {HTMLAnchorElement} link The link to test.
   * @returns {boolean} True for links written as docs.html, with or without an anchor.
   */
  function isDocsLink(link) {
    // The docs page's own "Docs" entry in the header goes nowhere new.
    if (link.getAttribute("aria-current") === "page") {
      return false;
    }
    // The written address, not the resolved one: on the docs page every "#anchor" resolves to docs.html.
    return link.getAttribute("href").startsWith("docs.html");
  }

  /**
   * Sends docs_link_clicked for a link to the docs.
   * @param {HTMLAnchorElement} link The link that was clicked.
   */
  function trackDocsLink(link) {
    capture(
      "docs_link_clicked",
      {
        target: link.getAttribute("href"),
        link_text: link.textContent.trim(),
        location: placeOf(link),
      },
      true,
    );
  }

  /** Listens for a question being opened. */
  function watchQuestions() {
    // The docs page's section list is also a <details>; it is navigation, not a question.
    for (const question of document.querySelectorAll("details:not(.side)")) {
      question.addEventListener("toggle", handleQuestionToggle);
    }
  }

  /**
   * Sends faq_opened when a question opens. Closing one sends nothing.
   * @param {Event} event The toggle event of a <details>.
   */
  function handleQuestionToggle(event) {
    const question = event.currentTarget;
    if (!question.open) {
      return;
    }
    const summary = question.querySelector("summary");
    if (!summary) {
      return;
    }
    capture("faq_opened", { question: summary.textContent.trim(), location: placeOf(question) }, false);
  }

  /** Listens for the theme switch. */
  function watchTheme() {
    // Watching the attribute, not the button, keeps this right whichever script flips it first.
    const observer = new MutationObserver(handleThemeChange);
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  }

  /** Sends theme_changed with the theme now showing. */
  function handleThemeChange() {
    capture("theme_changed", { theme: document.documentElement.dataset.theme }, false);
  }

  /** Starts section_viewed and the timing behind section_time. */
  function watchSections() {
    sections = [...document.querySelectorAll(".hero, section[id]")];
    if (sections.length === 0) {
      return;
    }

    if ("IntersectionObserver" in window) {
      // Fine steps: a section taller than the window never reaches half of itself,
      // so it is also checked against half of the window (see handleSectionsSeen).
      const thresholds = [];
      for (let step = 1; step <= 20; step += 1) {
        thresholds.push(step / 20);
      }
      const observer = new IntersectionObserver(handleSectionsSeen, { threshold: thresholds });
      for (const section of sections) {
        observer.observe(section);
      }
    }

    lastSampleAt = Date.now();
    setInterval(sampleSection, SAMPLE_MS);
    document.addEventListener("visibilitychange", handleVisibilityChange);
    window.addEventListener("pagehide", sendSectionTime);
  }

  /**
   * Sends section_viewed the first time a section is at least half visible.
   * @param {IntersectionObserverEntry[]} entries The sections whose visibility changed.
   * @param {IntersectionObserver} observer The observer, so a reported section can be dropped.
   */
  function handleSectionsSeen(entries, observer) {
    for (const entry of entries) {
      const sectionId = sectionName(entry.target);
      if (viewedSections.has(sectionId)) {
        continue;
      }
      const isHalfVisible = entry.intersectionRatio >= 0.5;
      const isFillingHalfTheWindow = entry.intersectionRect.height >= window.innerHeight * 0.5;
      if (!isHalfVisible && !isFillingHalfTheWindow) {
        continue;
      }
      viewedSections.add(sectionId);
      observer.unobserve(entry.target);
      capture("section_viewed", { section_id: sectionId }, false);
    }
  }

  /**
   * Finds the section taking up the most of the window.
   * @returns {Element | null} That section, or null when none is on screen.
   */
  function mostVisibleSection() {
    let best = null;
    let bestHeight = 0;
    for (const section of sections) {
      const box = section.getBoundingClientRect();
      const visibleHeight = Math.min(box.bottom, window.innerHeight) - Math.max(box.top, 0);
      if (visibleHeight > bestHeight) {
        best = section;
        bestHeight = visibleHeight;
      }
    }
    return best;
  }

  /** Adds the time since the last sample to the section now most visible. */
  function sampleSection() {
    const now = Date.now();
    const elapsed = Math.min(now - lastSampleAt, LONGEST_SAMPLE_MS);
    lastSampleAt = now;
    if (document.visibilityState !== "visible") {
      return;
    }
    const section = mostVisibleSection();
    if (!section) {
      return;
    }
    const sectionId = sectionName(section);
    let total = elapsed;
    if (sectionTime.has(sectionId)) {
      total += sectionTime.get(sectionId);
    }
    sectionTime.set(sectionId, total);
  }

  /** Sends the section times when the tab is hidden, and restarts the clock when it returns. */
  function handleVisibilityChange() {
    if (document.visibilityState === "hidden") {
      sendSectionTime();
      return;
    }
    // Time spent in another tab is not time spent reading.
    lastSampleAt = Date.now();
  }

  /**
   * Sends section_time, one event per section, with the seconds since the last send.
   * The totals are cleared afterwards, so a tab that is hidden twice never counts time twice
   * and the events of one page view add up to the time spent on it.
   */
  function sendSectionTime() {
    if (document.visibilityState === "visible") {
      // pagehide can arrive while still visible: count the seconds since the last sample.
      sampleSection();
    }
    for (const [sectionId, milliseconds] of sectionTime) {
      const seconds = Math.round(milliseconds / 1000);
      if (seconds < 1) {
        continue;
      }
      capture("section_time", { section_id: sectionId, seconds }, true);
    }
    sectionTime.clear();
  }

  /** Decides what to do when the page loads: nothing, ask, or start analytics. */
  function start() {
    if (POSTHOG_KEY === "") {
      return;
    }
    window.spectreConsent = { reset: resetConsent };
    const choice = readChoice();
    if (choice === GRANTED) {
      startAnalytics();
      return;
    }
    if (choice === DENIED) {
      return;
    }
    showBanner();
  }

  start();
})();
