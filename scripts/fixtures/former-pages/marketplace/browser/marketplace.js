// Marketplace reads the capsule catalog and the protected-item shelf, and asks
// Home to launch what a person chooses. The listing contract it reads lives in
// `src/listing.js`, beside the tests that pin it against Runtime's producer.
import "./words.js";
import {
  ACCESS_STATES,
  DECLINED_COPY,
  MAX_RUNTIME_CUSTODY_LISTINGS,
  RUNTIME_CUSTODY_MINT_ID,
  buyOutcomeFromAnswer,
  parseRuntimeCustodyListings,
  uint256Decimal,
  viewerForListing,
  marketListingStartFromInput,
  runtimeListingStateCopy,
  feeReplacementStatusCopy,
} from "./src/listing.js";
// The market listing contract (Runtime's `elastos.marketplace.listing/v1`)
// and the `buy_offer` answer contract, read exactly as `src/market-listing.js`
// and its test pin them against Runtime's producer. Buy is a separate
// workflow from open (shared-context.md D1): these never touch a mint.
import {
  CUSTODY_ELSEWHERE_COPY,
  buyRefusalCopy,
  offerCompletionMessage,
  DOWNLOAD_SAVED_COPY,
  MAX_MARKET_OFFERS,
  MARKET_CARD_ACCESS_SCHEMA_V1,
  MARKET_CARD_NO_ACCESS_SCHEMA_V1,
  downloadControl,
  downloadRefusalCopy,
  marketItemClaim,
  marketItemKey,
  offersWithRecordedAttempt,
  parseBuyOfferAnswer,
  parseMarketCardAccess,
  parseMarketCardNoAccess,
  parseMarketListing,
} from "./src/market-listing.js";
// An item Base has not finalized yet: Runtime answers its listing read
// `pending_finality`, and the card waits with its controls disabled.
import {
  FINALITY_CHECK_CONCURRENCY,
  PENDING_FINALITY_CODE,
  createFinalityWatch,
  estimatedReadyAt,
  finalityCheckResult,
  finalityCopy,
  pendingFinalityFromAnswer,
} from "./src/market-finality.js";
// Whether this person has access to an Explore item, from the chain's own
// answer: an item they hold offers Open, never Buy.
import { createAccessWatch, createReadSlots, listingReadOutcome } from "./src/market-access.js";
// The one control each Explore card offers, from what the page knows.
import { catalogCardControl, formatBadge } from "./src/market-card.js";
// Covers and metadata come from this Home's own content store, with its token.
import { createContentReader, hydrateContentImages } from "./src/content-reads.js";
import { sharedModelOffers, REMOTE_MODEL_ID, detailPublisher, rowSubtitle } from "./model-services.js?v=download-progress-20261112";
import { formatBytes } from "./byte-format.js?v=download-progress-20261112";
import {
  askForPublisher, foundAction, installFoundApp, missingServices, readFoundApps, readMarket, removeInstalledApp, removeService, removeWebspace,
} from "./src/found-apps.js";
// The price of a paid app, and buying its pass.
import { buyPass, isOver, NOBODY_KNOWS, passView, readPass, whatYouGet } from "./src/app-pass.js";
import { createHomeNavigationClient } from "/apps/home/home-navigation-client.js";
import { createWebAccess, notAllowedText } from "./web-access.js";

(function () {
  const params = new URLSearchParams(window.location.search);
  let homeToken = new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";
  const contentReader = createContentReader({ token: homeToken });
  const homeParentOrigin = params.get("home_origin") || "";
  const DEFAULT_POOL_CONNECT_API = "/api/protected-content/default-pool/connect";
  const DEFAULT_POOL_CONNECT_OPERATION = "protected_content.default_pool.connect";
  const DEFAULT_POOL_CONNECT_SCHEMA = "elastos.protected-content.default-pool.connect/v1";
  // Home renews this frame's launch authority before it expires (#532):
  // requests, content reads and an open model detail take the current token.
  createHomeNavigationClient({ homeToken, homeOrigin: homeParentOrigin, target: "marketplace",
    onHomeToken(token) {
      contentReader.setToken(token);
      detailModels?.setToken(token);
      homeToken = token;
    },
  });

  const state = {
    // What Marketplace still needs from the owner's web access list, or null.
    webAccess: null,
    webAccessSaves: 0,
    apps: [],
    // Apps other people published. `foundBusy` is the one being installed.
    foundApps: [],
    services: [],
    webspaces: [],
    foundLooking: false,
    foundBusy: "",
    // Home's last answer about the pass of each paid app, and what became of
    // the last press on Buy.
    passes: new Map(),
    passPresses: new Map(),
    mediaListings: [],
    destination: "discover",
    // Which of Media's three surfaces is showing. A reload returns to Explore.
    mediaTab: "explore",
    search: "",
    appLoading: true,
    mediaLoading: true,
    appLoadError: null,
    mediaLoadError: null,
    mediaTruncated: false,
    protectedContent: false,
    // Runtime policy: numbered copies are a trial that the owner switches on.
    ownedCopies: false,
    leftOut: null, // Home has not said it yet.
    modelCatalogState: "",
    sharedModels: [],
    sharedLoading: false,
    sharedLoaded: false,
    remoteAvailability: [],
    mediaRejected: 0,
    // Shops reads an outside index, so it carries the three answers that are
    // not "here are the channels": nobody has approved the read, the index
    // could not be reached, or it answered with nothing.
    shops: [],
    shopsLoading: false,
    shopsLoaded: false,
    shopsLoadError: null,
    shopsNeedsApproval: false,
    shopsUnavailable: false,
    shopsAwaitingApproval: false,
    // What this Home already holds on each channel, keyed by address:
    // "administrator", "subscribed", "none", or "unknown" when the chain
    // could not be read. An empty value is pending, an absent one unasked.
    shopAccess: new Map(),
    // The group a person opened from a "See all" link, or "" for the shelf.
    exploreGroup: "",
    // What anyone has minted, as the index reports it, merged by Runtime with
    // what this Home holds. Explore shows these; My listings never does.
    catalog: [],
    catalogLoading: false,
    catalogLoaded: false,
    // When the market was read for the list shown here (ms), for
    // CATALOG_STALE_MS. Home may have kept that list for a while.
    catalogReadAt: 0,
    // Explore shows the market only once the market has answered: with its
    // items, or with a request for approval. Until then it is loading, and a
    // market that could not be reached is said to be one.
    catalogReady: false,
    catalogFailed: false,
    catalogNeedsApproval: false,
    catalogAwaitingApproval: false,
    mediaRefreshing: false,
    // Which kind the chips are filtering to, and the order items arrive in.
    exploreFilter: "all",
    exploreSort: "newest",
  };
  // Made before the first load below, which already asks Home what is missing.
  const webAccess = createWebAccess({ getHomeToken: () => homeToken, parentOrigin: homeParentOrigin });

  // What each item's published metadata says about itself: the title its
  // creator typed and the cover they chose. Read once per item, from this
  // Home's own content store, and kept only for as long as this page lives.
  //
  // Presentation only. Price, quantity, availability and who may open it are
  // answered by Runtime in the listing itself and are never taken from here.
  const listingMetadata = new Map();
  // What identifies one item on this shelf.
  //
  // A listing this Home holds answers to its mint. An item known only to the
  // index has none, and is named by the asset instead: channel and token,
  // as the chain names it.
  const itemKey = (item) => item.mintId || item.catalogId || "";
  // What a price is denominated in, keyed by the token's address: its decimals
  // and the name a person knows it by. Read once from this Home, which holds
  // the same allow-list a mint is priced against.
  const payTokens = new Map();
  const listingMetadataAsked = new Set();

  // What each purchase in flight is waiting for, keyed by mint. Runtime
  // keeps the purchase; this only remembers what to show. After a reload,
  // Continue resumes the same attempt.
  const pendingMediaBuys = new Map();
  const pendingDownloads = new Set();
  let importInFlight = false;
  let defaultPoolConnectPending = false;
  const BUY_POLL_MS = 4000;
  // A first market read that fails is asked once more, after this long, and
  // then the page waits for the person. One retry per page open.
  const CATALOG_RETRY_MS = 2000;
  // How long one market read stays current. Explore looked at again after
  // this -- the tab chosen, or the page back in sight -- asks the market
  // again, so a page left open still shows what was minted since.
  const CATALOG_STALE_MS = 5 * 60 * 1000;
  let catalogRetryUsed = false;
  // Which market read is the latest. An older read that lands after a newer
  // one started (a refresh during the first load) changes nothing.
  let catalogReadSeq = 0;
  const BUY_POLL_BUDGET_MS = 15 * 60 * 1000;
  let detailPreviousFocus = null;
  let detailModels = null;
  let pendingModelLaunch = null;
  const MODEL_CONTENT_CID = /^bafybei[a-z2-7]{51}[aeimquy4]$/;
  const MODEL_OFFER_ID = /^model:[0-9a-f]{64}$/;

  // Runtime owns each purchase. The page keeps its controls for the same
  // account and asset, even if the seller changes the price or payment token.
  const pendingOfferBuys = new Map();
  // A purchase of an item Runtime answered is already in progress on terms
  // recorded earlier (`attempt_in_progress`), keyed like `pendingOfferBuys`:
  // The recorded offer belongs to this buyer and asset. It is null if the purchase
  // runs through another path and names no seller here. It lasts for this
  // page's life, and clears on any other answer for the item.
  const recordedOfferAttempts = new Map();
  // Which ledger:tokenId requests are already in flight, so a second Buy
  // press on the same Explore card cannot start a second `/listing` read.
  const catalogListingLoading = new Set();
  // What the last `ListingObject` this page actually read said about an
  // item's readability, keyed by `<ledger>|<token_id>` (lowercase) since a
  // catalog row has no chain namespace to complete `marketItemKey` with.
  // Never a guess from the index: only ever what Runtime answered.
  const marketAssetReadability = new Map();
  // The item that same `ListingObject` named, under the same key, so a
  // catalog row (which knows only ledger and token id) can name the whole
  // item when it asks Runtime for its copy.
  const marketAssetItems = new Map();
  // Which market items' copies are being fetched now, keyed like
  // `marketAssetReadability`, so a second press asks nothing more.
  const pendingMarketDownloads = new Set();
  // Catalog items Base has not finalized yet, keyed like
  // `marketAssetReadability`. Their Buy and Open stay disabled until a
  // listing read succeeds; the watch re-reads only items on screen.
  // Every market read a card starts -- finality re-checks and access reads
  // alike -- shares these slots, so at most FINALITY_CHECK_CONCURRENCY run.
  const marketReadSlots = createReadSlots(FINALITY_CHECK_CONCURRENCY);
  const finalityWatch = createFinalityWatch({
    check: checkCatalogFinality,
    onChange: () => repaintAfterFinalityCheck(),
    onTick: refreshFinalityCopy,
    setTimer: (callback, delay) => window.setTimeout(callback, delay),
    clearTimer: (timer) => window.clearTimeout(timer),
    now: () => Date.now(),
    slots: marketReadSlots,
  });
  // Explore cards this Home holds no copy of ask the chain, lazily and only
  // while shown, whether this person has access: held is Open, never Buy.
  const accessWatch = createAccessWatch({
    read: readCatalogAccess,
    waitsForFinality: (key) => finalityWatch.pendingReadyAt(key) !== null,
    gaveUpFinality: (key) => finalityWatch.gaveUp(key),
    onChange: () => repaintAfterFinalityCheck(),
    slots: marketReadSlots,
    now: () => Date.now(),
  });
  // The access-waiting cards in (or near) the viewport, and the observer that
  // keeps them; `null` where the browser has none.
  const accessOnScreen = new Set();
  const accessViewport = typeof window.IntersectionObserver === "function"
    ? new window.IntersectionObserver((entries) => syncAccessViewport(entries), { rootMargin: "200px" })
    : null;
  // A repaint after a finality check is already on its way.
  let finalityRepaintQueued = false;
  let sectionsRenderDeferred = false;
  let deferredFlushQueued = false;
  // The listing the offer sheet is currently showing, so a click on one of
  // its rows knows which offer it is buying.
  let currentOfferListing = null;
  // True while the sheet shows an item's properties (Details) rather than
  // its offers. Kept for the life of one opening, so a repaint keeps it.
  let currentOfferSheetProperties = false;
  let homeChromeReady = false;
  let lastHomeMenuManifestSignature = "";

  const els = {
    categoryList: document.querySelector("#category-list"),
    loadingState: document.querySelector("#loading-state"),
    loadError: document.querySelector("#load-error"),
    storeMain: document.querySelector("#store-main"),
    storeSections: document.querySelector("#store-sections"),
    storeTitle: document.querySelector("#store-title"),
    installedBadge: document.querySelector("#installed-badge"),
    detailModal: document.querySelector("#detail-modal"),
    detailContent: document.querySelector("#detail-content"),
    feeReplacementDialog: document.querySelector("#fee-replacement-dialog"),
    searchInput: document.querySelector("#search-input"),
    mediaHead: document.querySelector("#media-head"),
    mediaTabs: document.querySelector("#media-tabs"),
    mediaToolbar: document.querySelector("#media-toolbar"),
    mediaChips: document.querySelector("#media-chips"),
    mediaSort: document.querySelector("#media-sort"),
    importForm: document.querySelector("#import-listing"),
    importInput: document.querySelector("#import-listing-uri"),
    importSubmit: document.querySelector("#import-listing-submit"),
    toast: document.querySelector("#toast"),
  };

  const categories = [
    { id: "apps", label: say("marketplace.apps"), icon: "package" },
    { id: "viewers", label: say("marketplace.viewers"), icon: "play" },
    { id: "models", label: say("marketplace.models"), icon: "package" },
    { id: "content", label: say("marketplace.content"), icon: "document" },
  ];

  // Every model row and detail, local or shared, uses the content icon.
  const MODEL_ICON = { icon: "document", gradient: "gradient-green", iconRoute: "" };
  const FOUND_ICON = { icon: "package", gradient: appGradient("app"), iconRoute: "" };

  const icons = {
    package: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M16.5 9.4l-9-5.19M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"></path><polyline points="3.27 6.96 12 12.01 20.73 6.96"></polyline><line x1="12" y1="22.08" x2="12" y2="12"></line></svg>',
    play: '<svg viewBox="0 0 24 24" fill="currentColor"><polygon points="5 3 19 12 5 21 5 3"></polygon></svg>',
    document: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M7 3h7l4 4v14H7V3zm6 1.5V8h3.5L13 4.5zM9 12h6v1.5H9V12zm0 3h6v1.5H9V15z"/></svg>',
    search: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="11" cy="11" r="8"></circle><path d="m21 21-4.35-4.35"></path></svg>',
    close: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/></svg>',
    check: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M9 16.17 4.83 12l-1.42 1.41L9 19 21 7l-1.41-1.41z"/></svg>',
    share: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 3v12"></path><path d="m8 7 4-4 4 4"></path><path d="M5 13v6a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-6"></path></svg>',
    download: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 3v12"></path><path d="m8 11 4 4 4-4"></path><path d="M5 19h14"></path></svg>',
    mediaOutline: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><rect x="2.5" y="5.5" width="19" height="13" rx="3"></rect><path d="m10.5 9.8 4.6 2.7-4.6 2.7V9.8Z"></path></svg>',
    playFill: '<svg viewBox="0 0 24 24" fill="currentColor"><polygon points="7 4 20 12 7 20 7 4"></polygon></svg>',
    media: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="5" width="18" height="14" rx="2"></rect><path d="m10 9 5 3-5 3V9Z" fill="currentColor" stroke="none"></path></svg>',
  };

  const CAPSULE_ICON_ROUTE = /^\/apps\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_./-]+\.png$/;
  const MEDIA_TABS = ["explore", "shops", "mine"];
  const SHOP_ACCESS_STATES = ["administrator", "subscribed", "none", "unknown"];
  // The shelf's sections, in the order a person sees them, each matched by the
  // MIME Runtime published. The kind comes from Runtime rather than from the
  // creator's chosen category: a category is a label on a document this app
  // fetches separately and may not have yet, and a shelf that regroups itself
  // once a fetch lands is a shelf that moved under someone's hand.
  // `shape` is how a card holds its cover, and it follows what the thing is
  // rather than which kind Runtime calls it: an image and a video both fill a
  // frame, and only a document stands a page at the foot of the card.
  const EXPLORE_GROUPS = [
    { id: "videos", title: say("marketplace.videos"), shape: "wide", limit: 3, matches: (mime) => mime.startsWith("video/") },
    { id: "musics", title: say("marketplace.audio"), shape: "wide", limit: 3, matches: (mime) => mime.startsWith("audio/") },
    {
      id: "documents",
      title: say("marketplace.documents"),
      shape: "page",
      // A page is narrower than a frame, so one more fits the same row.
      limit: 5,
      matches: (mime) => mime === "application/pdf"
        || mime.startsWith("text/")
        || mime === "application/epub+zip"
        || mime === "application/msword"
        || mime.startsWith("application/vnd.openxmlformats-officedocument")
        || mime.startsWith("application/vnd.oasis.opendocument"),
    },
    { id: "images", title: say("marketplace.images"), shape: "wide", limit: 3, matches: (mime) => mime.startsWith("image/") },
    // Everything Runtime published that none of the above claims. It is named
    // rather than dropped: an item on this Home that no section wanted would
    // otherwise be invisible to the person who owns it.
    { id: "other", title: say("marketplace.other"), shape: "wide", limit: 3, matches: () => true },
  ];
  // How many items a section shows before it offers the rest, when its own
  // kind does not say. A shelf is meant to fit on screen.
  const EXPLORE_ROW_LIMIT = 3;
  // The app that makes a listing. Named once: this app launches it, and never
  // pretends to do its work.
  const CREATOR_CAPSULE_ID = "creator";
  // Currencies written as a mark rather than a name, which is both shorter on
  // a card and what a person already reads as money. Only the marks in common
  // use: a token nobody writes as a symbol keeps its name.
  const CURRENCY_MARKS = {
    USDC: "$",
    USDT: "$",
    USD: "$",
    ETH: "Ξ",
    WETH: "Ξ",
  };
  // A title longer than this is not a title. Bounded because it comes from a
  // document published by whoever minted the item.
  const MAX_LISTING_TITLE_CHARS = 120;
  // A shared link names the asset only (shared-context.md D3): the folder
  // CID, under either scheme a person might paste it with. No path, no
  // query, no seller -- the same shape `market-listing.js`'s own `ASSET_URI`
  // accepts, checked here before Runtime is asked anything.
  const NATIVE_PAY_TOKEN = "0x0000000000000000000000000000000000000000";

  // Load the register only when someone opens Your copies.
  let ownCopies = null;
  let copiesLoading = false;
  let copiesFailures = 0;
  async function loadCopies() {
    if (ownCopies) return ownCopies.load();
    if (copiesLoading) return;
    copiesLoading = true;
    try {
      // Browsers can remember a failed module fetch under its original URL.
      const retry = copiesFailures ? `?retry=${copiesFailures}` : "";
      const { createOwnCopies } = await import("./src/own-copies.js" + retry);
      const page = createOwnCopies({
        fetch: (...args) => fetch(...args),
        token: () => homeToken,
        active: () => state.destination === "copies",
        repaint: () => { if (state.destination === "copies") renderSections({ force: true }); },
        openDetail(detail) {
          renderDetail(detail);
          activateDetail();
          return els.detailContent;
        },
        closeDetail: () => { if (els.detailModal.classList.contains("active")) closeDetail(); },
        toast: (words, failed) => showToast(words, failed),
      });
      page.bind(els.storeSections);
      page.bind(els.detailContent);
      ownCopies = page;
    } catch {
      copiesFailures++;
    } finally {
      copiesLoading = false;
    }
    if (state.destination !== "copies") return;
    if (ownCopies) return ownCopies.load();
    renderSections({ force: true });
  }

  boot();

  async function boot() {
    renderCategories();
    bindEvents();
    announceHomeChrome();
    await loadData();
    render();
    applyModelsLaunch(modelsQueryFromLocation());
    const listingUri = params.get("listing_uri");
    if (listingUri) {
      await importListing(listingUri);
    }
    window.setInterval(lookAgain, 20_000);
  }

  // An app can be updated, withdrawn or removed elsewhere: in Inbox, with a
  // command, or by its publisher. Home names how its lists stand, so the
  // installed apps are read again only after a change.
  async function lookAgain() {
    if (document.visibilityState !== "visible" || state.foundBusy) return;
    const lists = await loadFoundApps();
    if (lists && lists !== state.lists && await readCatalog(true)) render();
  }

  function announceHomeChrome() {
    if (homeChromeReady || !homeToken || !homeParentOrigin || window.top === window) {
      return;
    }
    window.top.postMessage({ type: "home:app-ready", homeToken }, homeParentOrigin);
    homeChromeReady = true;
    syncHomeMenuManifest();
  }

  function syncHomeMenuManifest() {
    if (!homeChromeReady) {
      return;
    }
    const manifest = {
      type: "home:menu-manifest",
      homeToken,
      menus: [
        {
          title: say("marketplace.file"),
          items: [
            { label: say("marketplace.new_window"), cmd: "__new-window" },
            { label: say("marketplace.close_window"), cmd: "__close-window" },
          ],
        },
        {
          title: say("marketplace.view"),
          items: [{ label: say("marketplace.refresh"), cmd: "refresh" }],
        },
      ],
    };
    const signature = JSON.stringify(manifest.menus);
    if (signature === lastHomeMenuManifestSignature) {
      return;
    }
    lastHomeMenuManifestSignature = signature;
    window.top.postMessage(manifest, homeParentOrigin);
  }

  // A hidden tab reads nothing on its own; back in sight, the waiting cards
  // on screen pick up where they were, and a surface whose read went stale
  // while the page was away is asked again.
  function onVisibilityChange() {
    if (document.hidden) {
      finalityWatch.pause();
      accessWatch.pause();
      return;
    }
    finalityWatch.resume();
    accessWatch.resume();
    // Wallet may have changed accounts while Marketplace was hidden.
    // Keep pending reads, but drop channels that have left all three lists.
    if (state.shopAccess.size) {
      const current = new Set(state.shops.map((shop) => shop.address));
      for (const item of [...state.catalog, ...state.mediaListings]) current.add(item.ledger);
      const channels = [...state.shopAccess.keys()].filter((address) => current.has(address));
      state.shopAccess = new Map();
      loadShopAccess(channels).then(render);
      render();
    }
    syncFinalityWatch();
    ensureMediaTabData();
    lookAgain();
  }

  function bindEvents() {
    document.addEventListener("visibilitychange", onVisibilityChange);
    els.importForm.addEventListener("submit", (event) => {
    event.preventDefault();
    importListing(els.importInput.value);
  });

  els.searchInput.addEventListener("input", (event) => {
      state.search = event.target.value.trim().toLowerCase();
      renderSections({ force: true });
    });
    document.querySelectorAll("[data-destination]").forEach((node) => {
      if (node.closest("#category-list")) {
        return;
      }
      node.addEventListener("click", () => selectDestination(node.dataset.destination));
    });
    document.querySelector("#open-paid-apps").addEventListener("click", openPaidApps);
    els.mediaTabs.querySelectorAll("[data-media-tab]").forEach((node) => {
      node.addEventListener("click", () => selectMediaTab(node.dataset.mediaTab));
    });
    // The toolbar is in the page rather than rendered, so its controls are
    // bound here. `bindAppActions` only reaches markup this app drew.
    bindAppActions(els.mediaToolbar);
    els.mediaSort.addEventListener("change", (event) => {
      state.exploreSort = String(event.target.value || "newest");
      renderSections({ force: true });
    });
    els.detailModal.addEventListener("click", (event) => {
      if (event.target === els.detailModal) {
        closeDetail();
      }
    });
    document.addEventListener("keydown", (event) => {
      if (els.feeReplacementDialog?.open || document.querySelector("#paid-apps-dialog")?.open) return;
      if (event.key === "Escape" && document.querySelector(".menu-list:not([hidden])")) {
        event.preventDefault();
        const trigger = document.activeElement?.closest(".menu")?.querySelector('[aria-expanded="true"]');
        closeCardMenus();
        trigger?.focus({ preventScroll: true });
        return;
      }
      if (event.key === "Escape" && els.detailModal.classList.contains("active")) {
        event.preventDefault();
        closeDetail();
        return;
      }
      if (event.key === "Tab" && els.detailModal.classList.contains("active")) {
        trapDetailFocus(event);
      }
    });
    document.querySelector(".store-sidebar")?.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
        return;
      }
      const field = event.target;
      if (
        field instanceof HTMLElement &&
        (field.matches("input, textarea, select") || field.isContentEditable)
      ) {
        return;
      }
      const items = [...document.querySelectorAll(".store-nav-item:not([hidden])")];
      if (!items.length) {
        return;
      }
      const current = event.target.closest?.(".store-nav-item");
      let index = current
        ? items.indexOf(current)
        : items.findIndex((node) => node.classList.contains("selected"));
      if (index < 0) {
        index = 0;
      }
      event.preventDefault();
      const next = event.key === "ArrowDown"
        ? Math.min(items.length - 1, index + 1)
        : Math.max(0, index - 1);
      const item = items[next];
      item.focus();
      if (item.dataset.destination) selectDestination(item.dataset.destination);
    });
    document.addEventListener("click", (event) => {
      if (!event.target.closest(".menu")) {
        closeCardMenus({ asyncFlush: true });
      }
    }, true);
    window.addEventListener("message", handleTrustedHomeMessage);
  }

  function handleTrustedHomeMessage(event) {
    const data = event.data;
    const fromHome = event.source === window.top && event.origin === homeParentOrigin
      && data?.type === "elastos:runtime-events" && Array.isArray(data.events);
    if (fromHome && data.schema === "elastos.home.runtime-events/v1"
        && data.events.some(change => change?.kind === "web-access.changed")) {
      listingMetadataAsked.clear();
      contentReader.retryMissingImages();
      accessWatch.forget();
      // Drop outside rows and pending answers. Only the visible tab asks again.
      const clearCards = state.mediaTab === "explore" && state.catalog?.length > 0;
      if (state.catalog?.length || state.catalogLoading || state.catalogFailed) {
        if (state.catalogLoading) catalogReadSeq++;
        state.catalog = [];
        state.catalogReady = state.catalogLoaded = state.catalogLoading = false;
      }
      if (state.shops?.length || state.shopsLoading || state.shopsUnavailable || state.shopsLoadError) {
        state.shopsRead = null;
        state.shops = [];
        state.shopsLoaded = state.shopsLoading = false;
      }
      if (state.destination === "media") {
        if (!payTokens.size) loadPayTokens().then(render);
        render({ force: clearCards });
      }
      return readWebAccess().then(render);
    }
    // An answer in Inbox can be the yes to a new version.
    if (fromHome && data.events.some((change) => change?.scope === "inbox")) {
      lookAgain();
      return;
    }
    if (event.origin !== "null" || event.source !== window.parent) {
      return;
    }
    if (data?.type === "elastos.marketplace.navigate/v1") {
      const keys = data && typeof data === "object" ? Object.keys(data).sort() : [];
      if (data.homeToken !== homeToken || keys.length !== 3
          || keys[0] !== "homeToken" || keys[1] !== "query" || keys[2] !== "type") {
        return;
      }
      if (
        data.query &&
        typeof data.query === "object" &&
        !Array.isArray(data.query) &&
        Object.keys(data.query).length === 1 &&
        typeof data.query.listing_uri === "string"
      ) {
        void importListing(data.query.listing_uri);
      } else {
        applyModelsLaunch(data.query);
      }
      return;
    }
    if (data?.type !== "elastos:menu-command" || typeof data.cmd !== "string") {
      return;
    }
    handleHomeMenuCommand(data.cmd);
  }

  function modelsQueryFromLocation() {
    const query = {};
    const category = params.get("category");
    const modelCid = params.get("model_cid");
    if (category) query.category = category;
    if (modelCid) query.model_cid = modelCid;
    return query;
  }

  function modelsLaunchQuery(query) {
    if (!query || typeof query !== "object" || Array.isArray(query) || query.category !== "models") {
      return null;
    }
    const keys = Object.keys(query);
    if (keys.length === 1 && keys[0] === "category") {
      return { category: "models" };
    }
    if (keys.length === 2 && Object.prototype.hasOwnProperty.call(query, "model_cid")
        && MODEL_CONTENT_CID.test(query.model_cid)) {
      return { category: "models", model_cid: query.model_cid };
    }
    return null;
  }

  function applyModelsLaunch(query) {
    const launch = modelsLaunchQuery(query);
    if (!launch) {
      return;
    }
    pendingModelLaunch = launch.model_cid ? launch : null;
    selectDestination("models");
    openPendingModelDetail();
  }

  function openPendingModelDetail() {
    const launch = pendingModelLaunch;
    if (!launch?.model_cid) {
      return;
    }
    const app = state.apps.find((candidate) => candidate.modelCid === launch.model_cid);
    if (!app) {
      return;
    }
    pendingModelLaunch = null;
    showAppDetail(app.id);
  }

  function openReadyModelInAssistant({ cid, offer_id }) {
    if (!MODEL_CONTENT_CID.test(cid || "")) {
      return;
    }
    if (window.top === window || !homeParentOrigin) {
      showToast(say("marketplace.open_marketplace_from_home_to_use_this_model"), true);
      return;
    }
    const query = { model_cid: cid };
    if (MODEL_OFFER_ID.test(offer_id || "")) {
      query.offer_id = offer_id;
    }
    window.top.postMessage({
      type: "home:open-target",
      target: "assistant",
      query,
      homeToken,
    }, homeParentOrigin);
  }

  function handleHomeMenuCommand(command) {
    if (command === "refresh") {
      closeCardMenus({ flush: false });
      // View > Refresh also reads an open model detail again, in place.
      void detailModels?.refresh();
      loadData()
        .then(render)
        .catch((error) => {
          showToast(publicError(error.message, say("marketplace.couldnt_load_apps")), true);
        });
    }
  }

  function renderCategories() {
    els.categoryList.replaceChildren();
    for (const category of categories) {
      const button = document.createElement("button");
      button.className = "store-nav-item";
      button.type = "button";
      button.dataset.destination = category.id;
      button.hidden = ["models", "content"].includes(category.id);
      button.innerHTML = `
        <span class="store-nav-icon" aria-hidden="true">${icons[category.icon] || icons.package}</span>
        <span class="store-nav-label-text">${escapeHtml(category.label)}</span>
      `;
      button.addEventListener("click", () => selectDestination(category.id));
      els.categoryList.append(button);
    }
  }

  async function loadData() {
    state.appLoading = true;
    state.mediaLoading = true;
    state.appLoadError = null;
    state.mediaLoadError = null;
    renderSurfaceState();
    await Promise.all([
      loadFoundApps(),
      loadCatalogData().then(() => {
        render();
        if (!state.protectedContent) {
          state.mediaLoading = false;
          return undefined;
        }
        return loadMediaData().then(render);
      }),
      ...(state.sharedLoaded ? [loadSharedModels()] : []),
      loadPayTokens().then(render),
      readWebAccess().then(render),
    ]);
  }

  function pause(ms) { return new Promise((resolve) => { window.setTimeout(resolve, ms); }); }
  function asHome(more) { return { fetch: (...args) => fetch(...args), token: homeToken, ...more }; }
  function foundApp(id) { return state.foundApps.find((app) => app.id === id); }

  // Published apps arrive while Home runs, so this list is read again now and
  // then. A look that failed changes nothing. The answer is how Home's lists stand.
  async function loadFoundApps() {
    const newer = newest("found");
    const market = await readMarket(asHome()).catch(() => null);
    if (!market || !newer()) return "";
    const known = JSON.stringify([state.foundApps, state.services, state.webspaces, state.foundLooking]);
    const changed = JSON.stringify([market.apps, market.services, market.webspaces, market.looking]) !== known;
    // Home decides which installed apps can open when a service starts or stops.
    const helpers = (rows = []) => JSON.stringify(rows.map(({ id, cid, state }) => [id, cid, state]));
    const reload = helpers(state.services) !== helpers(market.services) || state.appLoadError;
    if (reload) {
      await loadCatalogData();
      if (!newer()) return "";
    }
    state.foundApps = market.apps;
    state.services = market.services;
    state.webspaces = market.webspaces;
    state.foundLooking = market.looking;
    if ((changed || reload) && !state.appLoading) render();
    checkShownFound();
    return market.lists;
  }

  // The offer in the open details can end, or the app comes another way. A
  // purchase that runs goes on.
  function checkShownFound() {
    const press = state.passPresses.get(shownFound);
    if (!shownFound || !sheetStands() || (press && !isOver(press.answer))) return;
    const app = foundApp(shownFound);
    if (app) {
      // A price is shown only for an available app. Its helper can disappear during Buy.
      if (foundStands(app) !== shownFoundState) redrawDetail(() => showFoundDetail(app.id));
      return;
    }
    const at = (what) => els.detailContent.querySelector(what);
    els.detailContent.querySelectorAll("[data-app]").forEach((button) => {
      if (button === document.activeElement) at(".modal-footer [data-action='close-detail']").focus();
      button.remove();
    });
    const chip = at(".trust-chip");
    if (chip) chip.outerHTML = `<span role="alert">${say("marketplace.this_offer_changed_or_ended_close_it_and_look")}</span>`;
  }

  // Home's card for a new publisher stays open for five minutes. The owner's
  // answer to it, "ended" when the offer is gone, or nothing.
  const PUBLISHER_WAIT_MS = 300_000;
  async function publisherAnswer(appId, giveUpAt) {
    while (Date.now() < giveUpAt) {
      await pause(2000);
      const found = await readFoundApps(asHome()).catch(() => null);
      const row = found?.apps.find((app) => app.id === appId);
      if (found && !row) return "ended";
      if (row && !row.asked) return row.trusted ? "approved" : "refused";
    }
    return "";
  }

  // A purchase can finish while another app installs. Look up its offer again
  // when its turn comes, even if the previous installation failed.
  let installations = Promise.resolve();
  function installFound(appId, bought = "", brought = new Map()) {
    if (state.foundBusy && !bought) return;
    const run = () => installOne(appId, bought, brought);
    installations = installations.then(run, run);
    return installations;
  }

  async function installOne(appId, bought, brought) {
    const app = foundApp(appId);
    if (!app) return showToast(say("marketplace.bought_this_app_is_no_longer_offered", { bought }), true);
    if (app.unavailable) return showToast(bought + app.unavailable, true);
    if (!bought || shownFound === app.id) closeDetail();
    state.foundBusy = app.id;
    render();
    // The services it uses come first. The owner says yes to each in Inbox.
    // Buy may have brought services on either side of a market refresh.
    const asked = [...brought.values()].filter(Boolean);
    let answer = { done: true };
    for (const need of missingServices(app, state.foundApps)) {
      if (brought.has(need.service)) continue;
      if (!need.offer) {
        answer = { failed: true, message: say("marketplace.name_needs_the_service_word_and_nobody_offers", { name: app.name, word: need.word }) };
        break;
      }
      answer = await installOffer(need.offer);
      if (!answer.done) break;
      if (answer.asks) asked.push(need.word);
    }
    if (answer.done) answer = await installOffer(app);
    if (asked.length) {
      const names = asked.join(" and ");
      answer = { ...answer, message: answer.done
        ? say("marketplace.message_it_uses_the_service_asked_say_yes_to", { message: answer.message, asked: names })
        : say("marketplace.message_the_request_for_asked_is_still_in_inbox", { message: answer.message, asked: names }) };
    }
    state.foundBusy = "";
    await sayInstalled(answer, bought);
  }

  // One offer, from the press to the end. It waits while Home asks about the publisher.
  async function installOffer(app) {
    const install = () => attempt(installFoundApp, app);
    const giveUpAt = Date.now() + PUBLISHER_WAIT_MS;
    let answer = await install();
    if (answer.waiting) showToast(answer.message);
    while (answer.waiting) {
      const owner = await publisherAnswer(app.id, giveUpAt);
      const kind = app.service ? "service" : "app";
      answer = owner === "approved" ? await install() : { failed: true, message: owner === "ended"
        ? say("marketplace.this_offer_changed_or_ended_the_kind_was_not", { kind })
        : say("marketplace.the_publisher_was_not_approved_the_kind_was", { kind }) };
    }
    return answer;
  }

  // The service the open details show, with the apps that go with it.
  let shownService = null;

  async function removeShownService(deleteFiles) {
    const service = shownService;
    if (!service) return;
    closeDetail();
    await sayInstalled(await attempt(() => removeService(asHome({ service, deleteFiles }))));
  }

  async function sayInstalled({ message, failed }, first = "") {
    await Promise.all([readCatalog(true), loadFoundApps()]);
    render();
    showToast(first + message, Boolean(failed));
  }

  // The WebSpace the open details show.
  let shownWebspace = null;

  async function removeShownWebspace() {
    const webspace = shownWebspace;
    if (!webspace) return;
    closeDetail();
    const answer = await attempt(() => removeWebspace(asHome({ webspace })));
    await loadFoundApps();
    render();
    showToast(answer.message, Boolean(answer.failed));
  }

  // Which found app the details show now, if any, and what its price says.
  let shownFound = "";
  // What its button stands for: the app came another way, or another install ended.
  let shownFoundState = "";
  function foundStands(app) { return `${app.installState} ${app.unavailable} ${state.foundBusy}`; }
  let shownPrice = "";

  // Only Home's answer to the last look has a price to press.
  async function lookAtPass(app) {
    newest(app.id)();
    state.passes.delete(app.id);
    paintPass(app.id);
    const newer = newest(app.id);
    const pass = await readPass(asHome({ app }))
      .catch(() => ({ state: "refused", code: "pass_unchecked" }));
    if (newer()) state.passes.set(app.id, pass);
    paintPass(app.id);
  }

  // Home keeps the purchase, so this only asks again until it ends. When the
  // page closes in between, Continue goes on with the same one.
  async function buyFoundPass(appId, offer) {
    const running = state.passPresses.get(appId);
    if (running && !isOver(running.answer)) return;
    const brought = new Map();
    const pressFor = (answer) => ({ offer, answer, asked: [...brought.values()].filter(Boolean).join(" and ") });
    const announce = (answer) => {
      state.passPresses.set(appId, pressFor(answer));
      paintPass(appId);
    };
    announce(null);
    // A sent payment must settle even if a service has since gone away.
    // Keep the pass as it was when pressed, across any refresh while we wait.
    const pass = state.passes.get(appId);
    const needed = foundApp(appId);
    if (needed && !pass?.paid) {
      for (const need of missingServices(needed, state.foundApps)) {
        if (!foundApp(appId)) break;
        const result = need.offer ? await installOffer(need.offer) : {
          message: say("marketplace.name_needs_the_service_word_and_nobody_offers", {
            name: needed.name, word: need.word,
          }),
        };
        if (!result.done) {
          announce({
            state: "refused", code: "app_refused", started: pass?.state === "buying", install: result,
          });
          await lookAtPass(needed);
          return;
        }
        brought.set(need.service, result.asks ? need.word : null);
      }
    }
    const signal = AbortSignal.timeout(BUY_POLL_BUDGET_MS);
    let app, answer;
    // Once Home has recorded the purchase, a question never starts another one.
    // Continue is that case: Home already said that this person is buying.
    let goOn = state.passes.get(appId)?.state === "buying";
    while (!signal.aborted) {
      // The publisher signs the offer again from time to time.
      app = foundApp(appId) || app;
      if (!app) break;
      answer = await buyPass(asHome({ app, offer, signal, goOn })).catch(() => ({ state: "unknown" }));
      // If that was the end, the same request buys anew. Home is only asked what is so.
      if (answer.state === "unknown") break;
      if (answer?.state === "trust") {
        showToast(say("marketplace.home_asks_if_you_trust_this_publisher_you_can"));
        const owner = await publisherAnswer(appId, Date.now() + PUBLISHER_WAIT_MS);
        answer = owner === "approved" ? null : { state: "refused", started: answer.started, code: owner === "ended" ? "terms_changed" : "no_publisher" };
      }
      if (isOver(answer)) break;
      goOn ||= answer?.state === "waiting";
      announce(answer);
      await pause(BUY_POLL_MS);
    }
    if (answer?.state === "held") {
      state.passPresses.delete(appId);
      newest(appId)(); // Older looks are over.
      state.passes.set(appId, answer);
      paintPass(appId);
      const bought = hasCopies(app) ? `${say("marketplace.you_have_a_copy")} ` : `${say("marketplace.you_have_the_pass")} `;
      await installFound(appId, bought, brought);
      return;
    }
    if (isOver(answer)) announce(answer);
    else state.passPresses.delete(appId);
    if (app) await lookAtPass(app);
    else paintPass(appId);
    // The unavailable details no longer have a price section to show the outcome.
    if (foundApp(appId)?.unavailable) {
      const press = isOver(answer) ? pressFor(answer) : null;
      const view = passView({ pass: state.passes.get(appId), press, numbered: hasCopies(app) });
      showToast(view.text || say("marketplace.homes_answer_did_not_arrive"), !view.held);
    }
  }

  // The installation the open details show. A refresh behind them can bring a
  // newer one, and that one is not what the person is asked about.
  let shownInstallation = null;

  // An item of the market can take the place of the details, for example from a link.
  let shownSheet = null;
  function sheetStands() { return shownSheet === els.detailContent.firstElementChild; }

  // The installed app or service of the open details, and how it was then.
  let shownRow = null;

  // It can get another version, be withdrawn or be removed while its details
  // stand open. A question about removing it stays: it is about what the
  // person saw, and only Open goes with the app that cannot open.
  function checkShownRow() {
    if (!shownRow || !sheetStands() || state.appLoading || state.appLoadError) return;
    const { name, find, draw, drawn } = shownRow;
    const row = find();
    if (!row && state.appsUnread) return;
    if (!row) {
      closeDetail();
      showToast(say("marketplace.name_is_no_longer_on_this_home", { name }));
      return;
    }
    if (JSON.stringify(row) === drawn) return;
    if (!els.detailContent.querySelector("[data-asked-at], [data-sure]")) {
      redrawDetail(draw);
      return;
    }
    const open = els.detailContent.querySelector("[data-action='open']");
    if (!open || row.launchable) return;
    if (open === document.activeElement) els.detailContent.querySelector(".modal-footer [data-action='close-detail']").focus();
    open.remove();
  }

  function rememberShown(name, find, draw) {
    shownRow = { name, find, draw, drawn: JSON.stringify(find()) };
  }

  // The newer version of an installed app that its publisher offers, if any.
  function updateOf(app) {
    return app.removable && state.foundApps.find((offer) => offer.installState === "update" && !offer.service
      && offer.publisher === app.removable.publisher_did && offer.name === app.removable.app_name);
  }

  // The same details with what is so now. The person stays where they are, and
  // `elastos-keyboard.js` gives the new button the keyboard that the old one had.
  let redrawing = false;
  function redrawDetail(draw) {
    const at = (what) => els.detailContent.querySelector(what);
    const [restore, open, scrolled] = [detailPreviousFocus, at(".technical-details")?.open, at(".modal-body")?.scrollTop];
    redrawing = true;
    try {
      draw();
    } finally {
      redrawing = false;
    }
    detailPreviousFocus = restore;
    if (open) at(".technical-details")?.setAttribute("open", "");
    if (scrolled) at(".modal-body").scrollTop = scrolled;
  }

  async function removeInstalled() {
    const removable = shownInstallation;
    if (!removable) return;
    closeDetail();
    await sayInstalled(await attempt(removeInstalledApp, removable));
  }

  async function askPublisher() {
    const asked = shownInstallation;
    if (!asked) return;
    closeDetail();
    const answer = await attempt(askForPublisher, asked);
    showToast(answer.message, Boolean(answer.failed));
    const closed = () => state.apps.some((app) => !app.publisherApproved && app.removable?.publisher_did === asked.publisher_did);
    const giveUpAt = Date.now() + PUBLISHER_WAIT_MS;
    while (answer.done && closed() && Date.now() < giveUpAt) {
      await pause(5000);
      await readCatalog(true);
    }
    if (answer.done) render();
  }

  async function attempt(ask, app) {
    try {
      return await ask(asHome({ app }));
    } catch {
      return { failed: true, message: say("marketplace.home_did_not_answer_try_again") };
    }
  }

  async function loadSharedModels() {
    if (state.sharedLoading) return;
    state.sharedLoading = true;
    state.sharedLoaded = true;
    state.sharedModels = [];
    state.remoteAvailability = [];
    render();
    let failed = false;
    try {
      const response = await fetch("/api/provider/model/offers_list", { method: "POST", headers: {
        "x-elastos-home-token": homeToken, "content-type": "application/json",
      }, body: "{}", signal: AbortSignal.timeout(35000) });
      if (!response.ok) throw new Error(say.english("marketplace.model_access_unavailable"));
      const reply = await response.json();
      if (reply?.status === "error") throw new Error(say.english("marketplace.model_access_unavailable"));
      state.sharedModels = sharedModelOffers(reply);
      state.remoteAvailability = (reply?.data ?? reply)?.remote_services || [];
    } catch {
      failed = true;
    }
    state.sharedLoading = false;
    render();
    if (failed && state.destination === "models") showToast(say("marketplace.couldnt_load_shared_models"), true);
  }

  async function loadCatalogData() {
    await readCatalog(false);
  }

  // A look that nobody asked for keeps what is shown when it fails. True when
  // this one brought the list.
  async function readCatalog(kept) {
    const newer = newest("catalog");
    try {
      const [catalogResponse, interfacesResponse] = await Promise.all([
        fetch("/api/capsules/catalog", { headers: { "x-elastos-home-token": homeToken } }),
        fetch("/api/capsules/interfaces", { headers: { "x-elastos-home-token": homeToken } }),
      ]);
      const catalog = await catalogResponse.json().catch(() => ({}));
      const interfaces = await interfacesResponse.json().catch(() => ({}));
      if (!kept && !newer()) return false;
      for (const [response, body, list] of [[catalogResponse, catalog, catalog.capsules], [interfacesResponse, interfaces, interfaces.interfaces]]) {
        if (!response.ok || !Array.isArray(list)) throw new Error(catalogErrorMessage(response, body));
      }
      // Home could not read which apps of other people are here. That is not none.
      const unread = catalog.apps_unread === true;
      if (kept && unread) return false;
      const { capsules } = catalog;
      const modelCids = new Set();
      for (const capsule of capsules.filter(item => item.source === "signed-model-catalog")) {
        if (catalog.model_catalog_state !== "verified" || capsule.role !== "content" || capsule.installed !== false || capsule.launchable !== false ||
            capsule.signature_state !== "catalog-signature-verified" || !/^bafybei[a-z2-7]{52}$/.test(capsule.cid) ||
            typeof capsule.publisher_did !== "string" || !capsule.publisher_did.startsWith("did:") ||
            !Number.isSafeInteger(capsule.content_size_bytes) || capsule.content_size_bytes <= 0 || modelCids.has(capsule.cid)) {
          throw new Error(say.english("marketplace.model_catalog_verification_is_unavailable"));
        }
        modelCids.add(capsule.cid);
      }
      const capsulesByName = new Map(capsules.map((capsule) => [String(capsule.name || ""), capsule]));
      const interfacesByCapsule = new Map();
      for (const entry of interfaces.interfaces) {
        const capsule = String(entry && entry.capsule || "");
        if (!capsule) {
          continue;
        }
        const records = interfacesByCapsule.get(capsule) || [];
        records.push(entry);
        interfacesByCapsule.set(capsule, records);
      }
      const apps = capsules
        .filter(listedInMarketplace)
        .map((capsule) => capsuleToApp(
          capsule,
          capsulesByName,
          interfacesByCapsule.get(String(capsule.name || "")) || [],
        ))
        .sort((left, right) => appSortKey(left).localeCompare(appSortKey(right)));
      if (kept && !newer()) return false;
      state.appsUnread = unread;
      state.lists = unread ? "" : catalog.lists;
      state.modelCatalogState = catalog.model_catalog_state || "";
      state.protectedContent = catalog.policy?.protected_content === true;
      state.ownedCopies = catalog.policy?.owned_copies === true;
      state.leftOut = catalog.policy?.left_out || [];
      state.apps = apps;
      state.appLoadError = null;
    } catch (error) {
      if (kept || !newer()) return false;
      state.apps = [];
      state.appLoadError = publicError(error.message, say("marketplace.couldnt_load_apps"));
    }
    state.appLoading = false;
    return !state.appLoadError;
  }

  // An older answer never replaces a newer one: true when this one may be shown.
  function newest(what) {
    const turn = state.turn = (state.turn || 0) + 1;
    const shown = state.shown ||= {};
    return () => turn >= (shown[what] || 0) && Boolean(shown[what] = turn);
  }

  async function loadMediaData() {
    const newer = newest("media");
    try {
      const payload = await postObjectProvider("list_runtime_custody", {});
      if (!newer()) return;
      state.mediaLoadError = null;
      const parsed = parseRuntimeCustodyListings(payload);
      state.mediaListings = parsed.listings;
      state.mediaTruncated = parsed.truncated;
      state.mediaRejected = parsed.rejected;
      if (typeof ensureFreeChannelAccess === "function") {
        ensureFreeChannelAccess(state.mediaListings);
      }
    } catch (error) {
      if (!newer()) return;
      state.mediaListings = [];
      state.mediaTruncated = false;
      state.mediaRejected = 0;
      state.mediaLoadError = publicError(error.message, say("marketplace.couldnt_load_your_items"));
    } finally {
      state.mediaLoading = false;
    }
  }

  // The market: everything anyone has minted, not only what this Home holds.
  //
  // Runtime has already converted the index's dialect into the values this
  // app speaks, and joined each item against this Home's own listings. What
  // arrives is therefore the same kind of thing the shelf already renders,
  // with one difference that matters: an item with no `mintId` is one this
  // Home holds nothing for, so it can be bought and cannot be opened.
  //
  // `retryOnce` is for the read a page makes by itself when Explore opens: a
  // market that fails to answer is asked once more after CATALOG_RETRY_MS,
  // and Explore keeps its loading state through the wait. A read a person
  // asked for (refresh, Try again) is made once.
  //
  // `kept` is for a read that nobody asked to be new, when Explore opens or
  // after a purchase: Home may answer with its list of the last five minutes.
  // The index itself needs about six seconds.
  async function loadCatalogItems({ retryOnce = false, kept = retryOnce } = {}) {
    const read = ++catalogReadSeq;
    const current = () => read === catalogReadSeq;
    state.catalogLoading = true;
    state.catalogFailed = false;
    renderSurfaceState();
    try {
      let answered = await readCatalogOnce(current, kept);
      if (!answered && retryOnce && !catalogRetryUsed && current()) {
        catalogRetryUsed = true;
        await new Promise((resolveWait) => setTimeout(resolveWait, CATALOG_RETRY_MS));
        if (current()) {
          answered = await readCatalogOnce(current, kept);
        }
      }
      if (current()) {
        state.catalogFailed = !answered;
      }
    } finally {
      await readWebAccess();
      // Attempted either way. Without this a failure is retried on every
      // paint, and a paint follows every retry -- which is a loop that asks
      // an outside service as fast as the page can draw.
      if (current()) {
        state.catalogLoaded = true;
        state.catalogLoading = false;
      }
    }
  }

  // A refused address and an outage look the same to a read that failed. Home
  // says which it is; when it cannot, the last answer stands.
  async function readWebAccess() {
    const saves = ++state.webAccessSaves;
    const answer = await webAccess.load().catch(() => state.webAccess);
    // An answer from before the last look or saved yes is old.
    if (saves === state.webAccessSaves) state.webAccess = answer;
  }

  async function allowWebAccess() {
    await webAccess.allow(state.webAccess.hosts);
    // Home saved it: the old refusal is over, even if the next reads fail.
    state.webAccess = null;
    state.webAccessSaves += 1;
    await Promise.all(!state.protectedContent
      ? [readWebAccess()]
      : state.mediaTab === "shops"
        ? [loadShopsData()]
        : [loadMediaData(), loadCatalogItems(), loadPayTokens()]);
  }

  function webAccessNotice() {
    if (!state.webAccess) {
      return "";
    }
    return `
      <div class="store-web-access" role="status">
        <p>${escapeHtml(state.webAccess.text)}</p>
        ${state.webAccess.canAllow
          ? `<button type="button" class="store-pill" data-action="allow-web-access">${say("marketplace.allow")}</button>`
          : ""}
      </div>
    `;
  }

  // One read of the market. True when the market answered -- with items, or
  // with a request for approval -- and false when it could not be reached.
  // A read that is no longer the latest leaves the state alone.
  async function readCatalogOnce(current, kept) {
    let answer = null;
    try {
      const response = await fetchWithTimeout(`/api/apps/marketplace/items${kept ? "?kept=1" : ""}`, {
        headers: { accept: "application/json", "x-elastos-home-token": homeToken },
      });
      const payload = await response.json();
      if (response.ok && !(payload.unavailable === true && payload.needsApproval !== true)) {
        answer = payload;
      }
    } catch {
      answer = null;
    }
    if (!current()) {
      return answer !== null;
    }
    state.catalogReadAt = Date.now() - 1000 * (Number(answer?.ageSecs) || 0);
    if (!answer) {
      // An unreachable market is not an empty one, and this Home's own items
      // are not the market: Explore says the market could not be read.
      state.catalog = [];
      state.catalogReady = false;
      state.catalogNeedsApproval = false;
      return false;
    }
    state.catalog = (Array.isArray(answer.items) ? answer.items : [])
      .map(catalogItemFromAnswer)
      .filter(Boolean);
    // An item the index published inside the finality window may not be
    // final yet, so its card starts waiting. Only shown cards are then read,
    // a few at a time; this asks the chain nothing by itself.
    // Runtime sends how long finality usually trails a mint; without it no
    // card is presumed waiting, and each one's own read decides.
    const nowSecs = Math.floor(Date.now() / 1000);
    for (const item of state.catalog) {
      const isFreeItem = item.quantity !== "" && uint256Decimal(item.quantity) === "0"
        && item.price !== "" && uint256Decimal(item.price) === "0";
      const readyAt = !isFreeItem && item.catalogOnly && item.accessState === "available"
        ? estimatedReadyAt(item.publishedAt, nowSecs, answer.finalityLagSecs)
        : null;
      if (readyAt !== null) {
        finalityWatch.estimate(catalogLedgerKey(item), readyAt);
      }
    }
    if (typeof ensureFreeChannelAccess === "function") {
      ensureFreeChannelAccess(state.catalog);
    }
    state.catalogNeedsApproval = answer.needsApproval === true;
    state.catalogReady = true;
    return true;
  }

  // One catalog item, in the shape the card already reads.
  //
  // Runtime screened and converted these; this keeps the page's own shape so
  // that a field it has never seen cannot reach a card, and so a catalog item
  // and a listing render through one function rather than two.
  function catalogItemFromAnswer(entry) {
    const ledger = String(entry && entry.ledger || "");
    const tokenId = String(entry && entry.tokenId || "");
    if (!/^0x[0-9a-f]{40}$/.test(ledger) || !/^0x[0-9a-f]{1,64}$/.test(tokenId)) {
      return null;
    }
    const accessState = String(entry && entry.accessState || "available");
    // A local holding can change the access state while its index price remains unknown.
    const rawPrice = String(entry.price ?? "");
    const amount = /^(?:[0-9]{1,78}|0x[0-9a-f]{1,64})$/i.test(rawPrice) ? BigInt(rawPrice) : null;
    const price = accessState !== "price_unavailable" && amount !== null && amount < (1n << 256n)
      ? `0x${amount.toString(16)}`
      : "";
    return {
      // A catalog item is identified by its asset until this Home holds a
      // listing for it; then it answers to that listing's mint like any other.
      mintId: String(entry && entry.mintId || ""),
      catalogId: `${ledger}:${tokenId}`,
      // The chain's own key (shared-context.md D2), kept apart from
      // `catalogId` so a Buy on this card can send exactly this and nothing
      // else -- never an account, never a mint this Home may not hold.
      ledger,
      tokenId,
      displayName: String(entry && entry.displayName || "").slice(0, 256),
      mimeType: catalogMimeType(String(entry && entry.contentCategory || "")),
      codecs: "",
      // The kind of a mint this Home holds, which the join reads from its
      // listing, in the two words a shelf row uses (listing.js
      // CONTENT_KINDS). Anything else is empty, and opens in the Reader,
      // which says what it cannot show.
      contentKind: ["media", "object"].includes(entry && entry.contentKind) ? entry.contentKind : "",
      quantity: `0x${Math.max(0, Number(entry && entry.quantity) || 0).toString(16)}`,
      price,
      payToken: String(entry && entry.payToken || ""),
      sellerAddress: String(entry && entry.sellerAddress || ""),
      publishedAt: Number(entry && entry.publishedAt) || 0,
      views: Number(entry && entry.views) || 0,
      metadataCid: cidOrEmpty(entry && entry.metadataCid),
      accessState: accessState === "price_unavailable" || ACCESS_STATES.includes(accessState)
        ? accessState
        : "available",
      purchaseInFlight: false,
      availability: null,
      // What this Home can do about it. An item it holds no listing for can be
      // bought; opening one needs the listing, which a purchase creates.
      catalogOnly: !entry || !entry.mintId,
    };
  }

  // The index reports a category where a listing reports a MIME. The shelf
  // groups on MIME, so the category is spelled as one -- `video` becomes
  // `video/*` -- rather than teaching the grouping a second vocabulary.
  function catalogMimeType(category) {
    const known = {
      video: "video/*",
      audio: "audio/*",
      image: "image/*",
      document: "application/pdf",
      ebook: "application/epub+zip",
      comic: "application/pdf",
      article: "text/plain",
    }[category];
    return known || "application/octet-stream";
  }

  // Asked once, early: a price is unreadable without it, and it is local
  // configuration rather than anything this Home has to reach out for.
  async function loadPayTokens() {
    try {
      const response = await fetchWithTimeout("/api/apps/marketplace/pay-tokens", {
        headers: { accept: "application/json", "x-elastos-home-token": homeToken },
      });
      if (!response.ok) {
        return;
      }
      const answer = await response.json().catch(() => ({}));
      for (const token of Array.isArray(answer.payTokens) ? answer.payTokens : []) {
        const address = String(token && token.address || "").toLowerCase();
        const decimals = Number(token && token.decimals);
        const symbol = String(token && token.symbol || "").slice(0, 12);
        if (/^0x[0-9a-f]{40}$/.test(address) && Number.isInteger(decimals) && decimals >= 0 && decimals <= 36) {
          payTokens.set(address, { decimals, symbol });
        }
      }
    } catch {
      // A shelf without this shows base units.
    }
  }

  async function loadShopsData() {
    const read = state.shopsRead = {};
    state.shopsLoading = true;
    state.shopsLoadError = null;
    renderSurfaceState();
    try {
      const response = await fetchWithTimeout("/api/apps/marketplace/channels", {
        headers: { accept: "application/json", "x-elastos-home-token": homeToken },
      });
      const answer = await response.json().catch(() => ({}));
      if (read !== state.shopsRead) return;
      if (!response.ok || !Array.isArray(answer.channels)) {
        throw new Error(catalogErrorMessage(response, answer));
      }
      state.shops = answer.channels.map(shopFromAnswer);
      state.shopsNeedsApproval = answer.needsApproval === true;
      state.shopsUnavailable = answer.unavailable === true;
      // Which cards to offer a subscription for is a separate question with a
      // separate answer, asked once the channels are known and never allowed
      // to hold the list up.
      loadShopAccess(state.shops.map((shop) => shop.address)).then(render);
    } catch (error) {
      if (read !== state.shopsRead) return;
      state.shops = [];
      state.shopsNeedsApproval = false;
      state.shopsUnavailable = false;
      state.shopsLoadError = publicError(error.message, say("marketplace.couldnt_load_channels"));
    } finally {
      await readWebAccess();
      // After a failure, wait for Try again or a permission change.
      if (read === state.shopsRead) {
        state.shopsLoaded = true;
        state.shopsLoading = false;
      }
    }
  }

  async function loadShopAccess(addresses) {
    if (!addresses.length) {
      return;
    }
    // Match Runtime's MARKET_CHANNEL_ACCESS_MAX. Start every batch now so
    // concurrent callers see all pending addresses in the same map.
    const limit = 64;
    if (addresses.length > limit) {
      const batches = [];
      for (let i = 0; i < addresses.length; i += limit) {
        batches.push(loadShopAccess(addresses.slice(i, i + limit)));
      }
      await Promise.all(batches);
      return;
    }
    // A late reply can update only the map that started this read.
    const shopAccess = state.shopAccess;
    for (const address of addresses) {
      if (!shopAccess.has(address)) shopAccess.set(address, "");
    }
    const answered = new Set();
    try {
      const response = await fetchWithTimeout("/api/apps/marketplace/channel-access", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          accept: "application/json",
          "x-elastos-home-token": homeToken,
        },
        body: JSON.stringify({ channels: addresses }),
      });
      if (response.ok) {
        const answer = await response.json().catch(() => ({}));
        if (answer?.unavailable !== true) {
          for (const entry of Array.isArray(answer.channels) ? answer.channels : []) {
            const channel = String(entry && entry.channel || "");
            const access = String(entry && entry.state || "");
            if (channel && SHOP_ACCESS_STATES.includes(access)) {
              shopAccess.set(channel, access);
              const lower = channel.toLowerCase();
              if (lower !== channel) {
                shopAccess.set(lower, access);
              }
              answered.add(channel);
              answered.add(lower);
            }
          }
        }
      }
    } catch {
      // Unsettled or unavailable cards settle below to "unknown" ("Access unknown")
      // instead of remaining stuck on "Checking…".
    }
    for (const address of addresses) {
      const lower = String(address || "").toLowerCase();
      if (!answered.has(address) && !answered.has(lower)) {
        shopAccess.set(address, "unknown");
        if (lower && lower !== address) {
          shopAccess.set(lower, "unknown");
        }
      }
    }
  }

  function ensureFreeChannelAccess(listings) {
    if (!Array.isArray(listings) || !listings.length) {
      return;
    }
    const missing = [];
    const seen = new Set();
    for (const item of listings) {
      if (!item || !item.ledger || item.price === "" || item.price === undefined || item.price === null) {
        continue;
      }
      if (uint256Decimal(item.quantity) !== "0" || uint256Decimal(item.price) !== "0") {
        continue;
      }
      const lower = String(item.ledger).toLowerCase();
      if (seen.has(lower) || state.shopAccess.has(lower) || state.shopAccess.has(item.ledger)) {
        continue;
      }
      seen.add(lower);
      missing.push(lower);
    }
    if (!missing.length) {
      return;
    }
    loadShopAccess(missing).then(render);
  }

  // Runtime has already bounded and screened these; this keeps the page's own
  // shape rather than rendering whatever arrived.
  function shopFromAnswer(entry) {
    return {
      address: String(entry && entry.address || ""),
      name: String(entry && entry.name || ""),
      description: String(entry && entry.description || ""),
      categories: (Array.isArray(entry && entry.categories) ? entry.categories : [])
        .map((value) => String(value || ""))
        .filter(Boolean),
      // A CID and nothing else. The page never takes a URL from the directory:
      // this Home serves the picture from its own node.
      imageCid: cidOrEmpty(entry && entry.imageCid),
      itemsCount: Number.isSafeInteger(entry && entry.itemsCount) && entry.itemsCount >= 0
        ? entry.itemsCount
        : 0,
    };
  }

  function skeletonRows(count) {
    return `<div class="store-row-grid store-skeleton-grid">${Array.from({ length: count }, () => `
      <div class="store-row store-row-skeleton" aria-hidden="true">
        <span class="store-skel-icon"></span>
        <span class="store-skel-text"><span></span><span></span></span>
        <span class="store-skel-pill"></span>
      </div>
    `).join("")}</div>`;
  }

  // Marketplace lists only what a person can open or get: apps, viewers and
  // content Home can open, and signed models. Home views, services and helpers
  // Home cannot open are not listed.
  function listedInMarketplace(capsule) {
    // An app the owner installed stays listed when it cannot open, so it can be removed.
    if (capsule.source === "signed-model-catalog" || capsule.source === "installed-app") return true;
    return capsule.launchable === true && Boolean(capsule.launch_target) && String(capsule.role || "").toLowerCase() !== "shell";
  }

  function capsuleToApp(capsule, capsulesByName, interfaceEntries) {
    const model = capsule.source === "signed-model-catalog";
    const role = String(capsule.role || "").toLowerCase();
    const installed = capsule.installed === true;
    // Wallet owns connector windows. Marketplace asks Home to open through Wallet.
    const walletConnector = ["wallet-metamask", "wallet-unisat", "wallet-walletconnect"].includes(capsule.name);
    const launchable = !model && Boolean(capsule.launchable && capsule.launch_target);
    const dependencies = (Array.isArray(capsule.requires) ? capsule.requires : [])
      .map((entry) => {
        const dependency = capsulesByName.get(String(entry && entry.name || ""));
        return dependency ? publicTitle(dependency) : "";
      })
      .filter(Boolean);
    return {
      // Two publishers may use one name, so an installed app is named by both.
      id: model ? `model:${capsule.cid}`
        : capsule.source === "installed-app" ? `installed:${capsule.publisher_did}:${capsule.name}` : String(capsule.name || ""),
      modelCid: model ? capsule.cid : null,
      contentBytes: model ? capsule.content_size_bytes : null,
      modelFit: model ? String(capsule.model_memory_fit || "") : "",
      name: publicTitle(capsule),
      // Runtime names a publisher only for a signed model or an installed item
      // whose package matches a record signed by a release key it trusts.
      developer: typeof capsule.publisher_did === "string" && capsule.publisher_did.startsWith("did:") ? capsule.publisher_did : "",
      publisherKey: String(capsule.publisher_key || ""),
      publisherApproved: capsule.publisher_approved === true,
      // Home says something of a maker only when nobody answers there.
      makerNote: String(capsule.maker_note || ""),
      category: appCategory(capsule, role),
      description: model ? modelDescription(capsule) : publicDescription(capsule),
      version: String(capsule.version || ""),
      installed,
      // Only an app from another publisher can be removed here.
      removable: capsule.active_cid && capsule.publisher_did
        ? { publisher_did: capsule.publisher_did, app_name: String(capsule.name || ""), install_number: capsule.install_number }
        : null,
      walletConnector,
      launchable,
      launchTarget: model ? "" : String(capsule.launch_target || ""),
      role,
      capsuleType: String(capsule.type || capsule.capsule_type || ""),
      trustState: String(capsule.trust_state || ""),
      signatureState: String(capsule.signature_state || ""),
      paymentState: String(capsule.payment_state || ""),
      drmState: String(capsule.drm_state || ""),
      iconRoute: catalogIconRoute(capsule),
      icon: appIcon(role),
      gradient: appGradient(role),
      badges: model ? ["model"] : appBadges(role, capsule, installed),
      acceptedContent: acceptedContentLabels(capsule, capsulesByName, interfaceEntries),
      dependencies,
      availableActions: model ? [say("marketplace.get_and_keep_on_this_home"), say("marketplace.open_in_assistant"), say("marketplace.remove_in_system_models")] : executableActions(interfaceEntries),
      viewerTitle: String(capsule.viewer_title || ""),
      sourceSummary: capsule.cid ? "SmartWeb" : say("marketplace.local"),
    };
  }

  // A signed catalogue entry may carry its own one-line description; without
  // one, Runtime's generic capsule text is replaced by the model's purpose.
  function modelDescription(capsule) {
    const description = String(capsule.description || "").trim();
    return description && !/\bruntime\b/i.test(description) ? description : say("marketplace.language_model_for_assistant");
  }

  function appCategory(capsule, role) {
    if (capsule.source === "signed-model-catalog") return "models";
    const category = String(capsule.category || "").toLowerCase();
    const canonical = {
      apps: "apps",
      viewers: "viewers",
      content: "content",
    };
    return canonical[category] || canonical[`${role}s`] || "apps";
  }

  function catalogIconRoute(capsule) {
    const capsuleName = String(capsule?.name || "").trim();
    const variants = (Array.isArray(capsule?.icon) ? capsule.icon : [])
      .filter((entry) => isValidCapsuleIconVariant(capsuleName, entry))
      .sort((left, right) => Number(left.size) - Number(right.size));
    if (!variants.length) {
      return "";
    }
    const preferred = variants.find((entry) => Number(entry.size) === 128) || variants[variants.length - 1];
    return preferred.route;
  }

  function isValidCapsuleIconVariant(capsuleName, entry) {
    if (!capsuleName) {
      return false;
    }
    const size = Number(entry?.size);
    const route = String(entry?.route || "");
    return Number.isFinite(size)
      && size > 0
      && CAPSULE_ICON_ROUTE.test(route)
      && !route.includes("..")
      && route.startsWith(`/apps/${capsuleName}/`);
  }

  function appIcon(role) {
    if (role === "viewer") return "play";
    if (role === "content") return "document";
    return "package";
  }

  function appGradient(role) {
    if (role === "viewer") return "gradient-blue";
    if (role === "content") return "gradient-green";
    return "gradient-teal";
  }

  function appBadges(role, capsule, installed) {
    const badges = [role || "app"];
    if (installed) badges.push("installed");
    if (String(capsule.drm_state || "") === "provider") badges.push("ddrm");
    if (String(capsule.payment_state || "") === "provider") badges.push("wallet");
    return [...new Set(badges)];
  }

  function executableActions(interfaceEntries) {
    const actions = [];
    for (const entry of interfaceEntries) {
      for (const binding of Array.isArray(entry?.bindings) ? entry.bindings : []) {
        if (binding?.executable !== true) {
          continue;
        }
        const methodId = String(binding.method || "");
        if (methodId === "capsule.open") {
          actions.push(say("marketplace.open"));
          continue;
        }
        const operation = methodId.split(".").filter(Boolean).at(-1);
        if (operation) {
          actions.push(titleCase(operation));
        }
      }
    }
    return [...new Set(actions.filter(Boolean))];
  }

  function acceptedContentLabels(capsule, capsulesByName, interfaceEntries) {
    const labels = (Array.isArray(capsule.accepted_content) ? capsule.accepted_content : [])
      .map((entry) => entry.title || capsulesByName.get(String(entry.name || ""))?.title || entry.name)
      .filter(Boolean);
    const extensions = new Set();
    for (const entry of interfaceEntries) {
      for (const method of Array.isArray(entry?.interface?.methods) ? entry.interface.methods : []) {
        for (const accepted of Array.isArray(method?.input_schema?.accepts) ? method.input_schema.accepts : []) {
          if (accepted?.mode === "unsupported_family_diagnostic") {
            continue;
          }
          for (const extension of Array.isArray(accepted?.extensions) ? accepted.extensions : []) {
            if (extension) {
              extensions.add(String(extension));
            }
          }
        }
      }
    }
    if (extensions.size) {
      labels.push(say("marketplace.value_files", { value: [...extensions].join(", ") }));
    }
    return [...new Set(labels)];
  }

  function appSortKey(app) {
    const categoryIndex = categories.findIndex((category) => category.id === app.category);
    return `${String(categoryIndex < 0 ? 99 : categoryIndex).padStart(2, "0")}:${app.name.toLowerCase()}`;
  }

  function render(options) {
    syncProtectedContent();
    syncOwnedCopies();
    selectDestination(state.destination, { silent: true });
    updateInstalledBadge();
    const surfaceBlocked = renderSurfaceState();
    if (surfaceBlocked) {
      // No sections were drawn, so no waiting card is on screen.
      syncFinalityWatch();
    } else {
      renderSections({ force: options?.force });
    }
    syncHomeMenuManifest();
    openPendingModelDetail();
    checkShownRow();
  }

  function syncProtectedContent() {
    // What the release leaves out has no empty category here.
    const left = state.leftOut, gone = (part) => !left || left.includes(part);
    const noPaid = gone("paid-content");
    document.querySelectorAll('[data-destination="models"], [data-destination="content"]').forEach((node) => {
      const id = node.dataset.destination;
      node.hidden = gone(id === "content" ? "paid-content" : id) && !state.apps.some((app) => app.category === id);
    });
    const context = document.querySelector?.(".store-product-context");
    if (left && context) {
      if (noPaid) context.textContent = say("marketplace.apps_on_this_home");
      context.style.visibility = "";
    }
    document.querySelectorAll('[data-destination="media"]').forEach((node) => {
      node.hidden = !state.protectedContent;
    });
    const mediaOffNote = document.querySelector?.("#media-off-note");
    if (mediaOffNote) {
      mediaOffNote.hidden = state.appLoading || Boolean(state.appLoadError) || state.protectedContent || noPaid;
    }
    if (!state.protectedContent && state.destination === "media") selectDestination("discover", { silent: true });
  }

  function syncOwnedCopies() {
    document.querySelector('[data-destination="copies"]').hidden = !state.ownedCopies;
    if (!state.ownedCopies && state.destination === "copies") selectDestination("discover", { silent: true });
  }

  function normalizeDestination(id) {
    if (id === "media") return state.protectedContent ? "media" : "discover";
    if (id === "installed") return "installed";
    if (id === "copies") return state.ownedCopies ? "copies" : "discover";
    if (categories.some((category) => category.id === id)) return id;
    return "discover";
  }

  function destinationTitle(id) {
    if (id === "media") return say("marketplace.media");
    if (id === "installed") return say("marketplace.installed");
    if (id === "copies") return say("marketplace.your_copies");
    const category = categories.find((entry) => entry.id === id);
    if (category) return category.label;
    return say("marketplace.discover");
  }

  function selectDestination(id, options = {}) {
    state.destination = normalizeDestination(id);
    if (state.destination === "models" && !state.sharedLoaded) void loadSharedModels();
    document.querySelectorAll("[data-destination]").forEach((node) => {
      const selected = node.dataset.destination === state.destination;
      node.classList.toggle("selected", selected);
      if (selected) node.setAttribute("aria-current", "page");
      else node.removeAttribute("aria-current");
    });
    els.storeTitle.textContent = destinationTitle(state.destination);
    const onMedia = state.destination === "media";
    // `media-studio.css` is the design's own stylesheet, scoped to this class
    // so it governs the Media surface and leaves the catalog alone. The scope
    // is switched on with the surface rather than wrapped around part of the
    // page, because both surfaces render into the same sections element.
    els.storeMain.classList.toggle("media-studio", onMedia);
    els.mediaHead.classList.toggle("hidden", !onMedia);
    syncMediaTabSelection();
    syncMediaChrome(onMedia);
    if (!options.silent) {
      if (state.destination === "copies") void loadCopies();
      const surfaceBlocked = renderSurfaceState();
      if (!surfaceBlocked) {
        renderSections({ force: true });
      }
    }
  }

  function normalizeMediaTab(id) {
    return MEDIA_TABS.includes(id) ? id : "explore";
  }

  function selectMediaTab(id) {
    const next = normalizeMediaTab(id);
    if (next === state.mediaTab) {
      // The tab a person is already on still takes them back to the whole of
      // it. Pressing Explore while inside one of its sections is how anyone
      // would expect to leave that section.
      if (state.exploreGroup) {
        state.exploreGroup = "";
        renderSections({ force: true });
      }
      return;
    }
    state.mediaTab = next;
    state.exploreGroup = "";
    state.exploreFilter = "all";
    syncMediaTabSelection();
    syncMediaChrome(true);
    // The surface a person left must not still be in the page while the one
    // they chose is loading. It is hidden rather than gone otherwise, which
    // leaves a shelf of items sitting underneath the word "Shops".
    els.storeSections.innerHTML = "";
    // Asked for the first time the person looks, and not before: asking is
    // what raises the approval request, and a Home whose owner never opened
    // Shops should never be asked about it.
    ensureMediaTabData();
    const surfaceBlocked = renderSurfaceState();
    if (!surfaceBlocked) {
      renderSections({ force: true });
    }
  }

  // The chrome each surface needs. Open link and Explore filters belong on Explore only.
  function syncMediaChrome(onMedia) {
    const explore = onMedia && state.mediaTab === "explore";
    els.importForm.classList.toggle("hidden", !explore);
    els.mediaToolbar.classList.toggle("hidden", !explore);
    ensureMediaTabData();
  }

  // Read this surface again, because a person asked.
  //
  // The market is an outside service and this Home's own records are on disk;
  // either can have moved since the page was drawn. It also says what it
  // found, so that finding nothing is noticed.
  async function refreshMediaSurface(control) {
    if (state.mediaRefreshing) {
      return;
    }
    state.mediaRefreshing = true;
    if (control) {
      control.disabled = true;
      control.setAttribute("aria-busy", "true");
    }
    try {
      state.catalogLoaded = false;
      state.shopsLoaded = false;
      state.shopAccess = new Map();
      // Every card's settled, failed or final state goes with the refresh
      // (D5, STAB-29): a card stuck on Unavailable is asked again.
      accessWatch.forget();
      const reads = state.mediaTab === "shops"
        ? [loadShopsData()]
        : [loadMediaData(), loadCatalogItems(), loadPayTokens()];
      await Promise.all(reads);
      render();
      const found = refreshSummary();
      if (found) showToast(found);
    } finally {
      state.mediaRefreshing = false;
      if (control) {
        control.disabled = false;
        control.removeAttribute("aria-busy");
      }
    }
  }

  // What the refresh found. Only a list that was read has a count.
  function refreshSummary() {
    const { destination, loading, error } = surfaceState();
    if (destination === "apps" || loading) return "";
    if (error) return error;
    if (state.mediaTab === "shops") {
      if (state.shopsNeedsApproval) {
        return say("marketplace.channels_need_your_approval");
      }
      return state.shopsUnavailable
        ? say("marketplace.channel_list_unavailable")
        : `${state.shops.length} ${state.shops.length === 1 ? "channel" : "channels"}.`;
    }
    const mine = state.mediaListings.filter((listing) => listing.accessState === "creator").length;
    const total = exploreSourceItems().length;
    if (state.mediaTab === "explore") {
      if (state.catalogLoading) return "";
      if (state.catalogFailed) return say("marketplace.couldnt_reach_the_market");
      if (state.catalogNeedsApproval) return say("marketplace.the_market_needs_your_approval");
    }
    return say("marketplace.total_items_mine_yours", { total, mine });
  }

  // What the surface a person is looking at needs, asked for once.
  //
  // Called when Media is opened as well as when a tab is chosen, because
  // Explore is where a person lands: a load that only happened on a switch
  // would never happen for the tab they never switch to.
  //
  // Asking is what raises an approval, so a surface nobody opens asks for
  // nothing.
  function ensureMediaTabData() {
    if (state.destination !== "media") {
      return;
    }
    if (state.mediaTab === "shops" && !state.shopsLoaded && !state.shopsLoading) {
      loadShopsData().then(render);
    }
    // A clock that was put back says nothing about the age: that is stale too.
    const catalogAge = Date.now() - state.catalogReadAt;
    const catalogStale = !state.catalogLoaded || catalogAge < 0 || catalogAge >= CATALOG_STALE_MS;
    if (state.mediaTab === "explore" && catalogStale && !state.catalogLoading) {
      // Home's list is of the same age as the stale one here: ask the market.
      loadCatalogItems({ retryOnce: true, kept: !state.catalogLoaded }).then(render);
    }
  }

  function syncMediaTabSelection() {
    els.mediaTabs.querySelectorAll("[data-media-tab]").forEach((node) => {
      const selected = node.dataset.mediaTab === state.mediaTab;
      node.classList.toggle("selected", selected);
      node.setAttribute("aria-selected", selected ? "true" : "false");
    });
  }

  function matchesSearch(app) {
    if (!state.search) return true;
    const haystack = [app.name, app.description, app.developer, app.role, app.category, app.badges.join(" ")]
      .join(" ")
      .toLowerCase();
    return haystack.includes(state.search);
  }

  function filteredByDestination() {
    return state.apps.filter((app) => {
      if (state.destination === "installed") return app.installed && matchesSearch(app);
      if (state.destination !== "discover" && app.category !== state.destination) return false;
      return matchesSearch(app);
    });
  }

  function renderSurfaceState() {
    const surface = surfaceState();
    els.loadingState.classList.toggle("hidden", !surface.loading);
    if (surface.loading) {
      els.loadingState.innerHTML = skeletonRows(surface.destination === "media" ? 3 : 6);
      els.storeSections.classList.add("hidden");
      els.loadError.classList.add("hidden");
      els.loadError.innerHTML = "";
      return true;
    }
    els.loadingState.innerHTML = "";
    els.loadingState.classList.add("hidden");
    if (!surface.error) {
      els.loadError.classList.add("hidden");
      els.loadError.innerHTML = "";
      return false;
    }
    els.storeSections.classList.add("hidden");
    els.loadError.classList.remove("hidden");
    els.loadError.innerHTML = `
      <div class="store-error-card">
        <div class="store-error-title">${escapeHtml(surface.title)}</div>
        <div class="store-error-body">${escapeHtml(surface.error)}</div>
        <button type="button" class="store-pill" data-action="${surface.retryAction}">${say("marketplace.retry")}</button>
      </div>
    `;
    bindAppActions(els.loadError);
    return true;
  }

  function surfaceState() {
    if (state.destination === "media") {
      // Each Media tab reports its own loading and failure, so a channel
      // directory that cannot be reached leaves the shelf exactly as it was.
      if (state.mediaTab === "shops") {
        return {
          destination: "shops",
          loading: state.shopsLoading,
          error: state.shopsLoadError,
          retryAction: "retry-shops",
          title: say("marketplace.couldnt_load_channels_2"),
        };
      }
      return {
        destination: "media",
        loading: state.mediaLoading,
        error: state.mediaLoadError,
        retryAction: "retry-media",
        title: say("marketplace.couldnt_load_your_items_2"),
      };
    }
    return {
      destination: "apps",
      loading: state.appLoading,
      error: state.appLoadError,
      retryAction: "retry",
      title: say("marketplace.couldnt_load_apps_2"),
    };
  }

  function hasOpenCardMenu() {
    return state.destination === "media" && state.mediaTab !== "shops"
      && !els.storeSections.classList.contains("hidden")
      && Boolean(els.storeSections.querySelector(".menu-list:not([hidden])"));
  }

  // Preserve the exact action a person is about to use, including the gap
  // between focusing the menu control and pressing Enter.
  function storeSectionsFocusMark() {
    const active = document.activeElement;
    if (els.detailModal.classList.contains("active") || !els.storeSections.contains(active)) {
      return null;
    }
    const cardId = active.closest(".card[data-id]")?.dataset.id;
    const action = active.dataset.action;
    return cardId && action ? { cardId, action } : null;
  }

  function restoreStoreSectionsFocus(mark) {
    if (!mark || els.detailModal.classList.contains("active")) {
      return;
    }
    const card = [...els.storeSections.querySelectorAll(".card[data-id]")]
      .find((node) => node.dataset.id === mark.cardId);
    const control = [...(card?.querySelectorAll("[data-action]") || [])]
      .find((node) => node.dataset.action === mark.action
        && !node.disabled && node.getAttribute("aria-disabled") !== "true");
    control?.focus({ preventScroll: true });
  }

  function flushDeferredSectionsRender({ async = false } = {}) {
    if (!sectionsRenderDeferred || hasOpenCardMenu()) {
      return;
    }
    if (async) {
      if (!deferredFlushQueued) {
        deferredFlushQueued = true;
        // Let the clicked control handle the event before replacing it.
        window.setTimeout(() => {
          deferredFlushQueued = false;
          flushDeferredSectionsRender();
        }, 0);
      }
      return;
    }
    renderSections();
  }

  function renderSections({ force = false } = {}) {
    if (!force && hasOpenCardMenu()) {
      sectionsRenderDeferred = true;
      return;
    }
    sectionsRenderDeferred = false;
    const focusMark = storeSectionsFocusMark();
    // A paint that a person asked for does not wait for an open menu: the
    // same menu opens again on the new card, with the action they were on.
    const openMenu = els.storeSections.querySelector?.('[data-action="card-menu"][aria-expanded="true"]');
    const focusedAction = openMenu?.parentElement.contains(document.activeElement)
      ? document.activeElement.dataset.action : null;
    drawSections();
    restoreStoreSectionsFocus(focusMark);
    if (openMenu && !openMenu.isConnected) {
      const trigger = cardMenuTrigger(openMenu.dataset.mint);
      if (trigger) {
        openCardMenu(trigger);
        const action = focusedAction && Array.from(trigger.parentElement.querySelectorAll("button:enabled"))
          .find((button) => button.dataset.action === focusedAction);
        if (focusedAction) (action || trigger).focus({ preventScroll: true });
      }
    }
    // Every paint says which waiting items are on screen; only those keep a
    // re-check running.
    syncFinalityWatch();
  }

  function drawSections() {
    if (surfaceState().loading || surfaceState().error) {
      return;
    }
    els.storeSections.classList.remove("hidden");
    if (state.destination === "media") {
      renderMediaSections();
      return;
    }
    if (state.destination === "installed") {
      renderInstalledSections();
      return;
    }
    if (state.destination === "copies") {
      if (ownCopies) {
        els.storeSections.innerHTML = ownCopies.html(state.search);
      } else if (copiesLoading) {
        els.storeSections.innerHTML = `<p class="copies-note" role="status">${say("marketplace.home_looks_for_your_copies")}</p>`;
      } else {
        els.storeSections.innerHTML = `<p role="status">${say("marketplace.home_did_not_answer_try_again")}</p>
          <button type="button" class="store-pill" data-action="see-all" data-destination="copies">${say("marketplace.retry")}</button>`;
        bindAppActions(els.storeSections);
      }
      return;
    }
    if (state.destination !== "discover") {
      renderCategorySections();
      return;
    }
    renderDiscoverSections();
  }

  function renderDiscoverSections() {
    const parts = [];
    const installed = state.apps.filter((app) => app.installed && matchesSearch(app));
    if (installed.length) {
      parts.push(renderSection(say("marketplace.installed"), installed.slice(0, 9), {
        seeAllDestination: "installed",
      }));
    }
    const found = state.foundApps.filter((app) => app.installState !== "installed" && app.installState !== "waiting"
      && (!state.search || `${app.name} ${app.description}`.toLowerCase().includes(state.search)));
    parts.push(servicesSection());
    parts.push(webspacesSection());
    if (found.length) {
      parts.push(`
      <section class="store-section" id="found-apps">
        <div class="store-section-head"><h2 class="store-section-title">${say("marketplace.published_by_other_people")}</h2></div>
        <div class="store-row-grid">${found.map(renderFoundRow).join("")}</div>
      </section>`);
    } else if (state.foundLooking) {
      parts.push(`
      <section class="store-section" id="found-apps-looking">
        <div class="store-section-head"><h2 class="store-section-title">${say("marketplace.published_by_other_people")}</h2></div>
        <p class="store-inline-note" role="status">${say("marketplace.looking_for_apps_this_can_take_15_minutes")}</p>
      </section>`);
    }
    for (const category of categories) {
      const apps = state.apps.filter((app) => app.category === category.id && matchesSearch(app));
      if (!apps.length) {
        continue;
      }
      parts.push(renderSection(category.label, apps, {
        seeAllDestination: category.id,
      }));
    }
    if (!parts.some(Boolean)) {
      els.storeSections.innerHTML = webAccessNotice() + emptyState(
        state.search ? say("marketplace.no_results") : say("marketplace.no_apps_to_show"),
        state.search ? say("marketplace.try_a_different_search") : say("marketplace.apps_on_this_home_will_appear_here"),
        icons.search,
      );
      bindAppActions(els.storeSections);
      return;
    }
    els.storeSections.innerHTML = webAccessNotice() + parts.join("");
    bindAppActions(els.storeSections);
  }

  // Models use the same store rows as every category: models this Home can run,
  // then models shared with it.
  function renderModels() {
    const matches = item => !state.search || JSON.stringify(item).toLowerCase().includes(state.search);
    const rows = [
      ...filteredByDestination().map(renderAppRow),
      ...state.sharedModels.filter(matches).map(renderSharedModelRow),
    ];
    if (!rows.length) {
      els.storeSections.innerHTML = state.sharedLoading ? skeletonRows(3)
        : state.search ? emptyState(say("marketplace.no_results"), say("marketplace.try_a_different_search"), icons.search)
        : state.modelCatalogState === "unavailable" ? emptyState(say("marketplace.models_are_not_available_right_now"), "", icons.search)
        : state.modelCatalogState === "unconfigured" ? emptyState(say("marketplace.no_models_to_show"), say("marketplace.this_version_of_home_offers_none_that_run_on"), icons.search)
        : emptyState(say("marketplace.no_models_to_show"), say("marketplace.choose_another_category_from_the_sidebar"), icons.search);
      return;
    }
    const unreachable = state.sharedLoading ? 0 : state.remoteAvailability.filter(service => service.status !== "reachable").length;
    els.storeSections.innerHTML = `
      <section class="store-section">
        <div class="store-row-grid">${rows.join("")}</div>
        ${unreachable ? `<p class="store-inline-note" role="status">${say("marketplace.unreachable_approved_services_are_not", { unreachable })}</p>` : ""}
      </section>
    `;
    bindAppActions(els.storeSections);
  }

  function renderSharedModelRow(model) {
    return `
      <article class="store-row" data-action="shared-detail" data-offer="${escapeAttr(model.id)}" tabindex="0" aria-label="${escapeAttr(model.title)}" aria-description="${say("marketplace.enter_shows_more")}">
        ${appIconHtml(MODEL_ICON, "store-row-icon")}
        <div class="store-row-text">
          <div class="store-row-title">${escapeHtml(model.title)}</div>
          <div class="store-row-sub">${say("marketplace.shared_by_owner", { owner: escapeHtml(model.owner) })}</div>
        </div>
        <button class="store-pill" type="button" data-action="use-shared-model" data-offer="${escapeAttr(model.id)}" aria-label="${say("marketplace.open_title", { title: escapeAttr(model.title) })}">${say("marketplace.open")}</button>
      </article>
    `;
  }

  function renderCategorySections() {
    if (state.destination === "models") { renderModels(); return; }
    const apps = filteredByDestination();
    if (!apps.length) {
      els.storeSections.innerHTML = emptyState(
        state.search ? say("marketplace.no_results") : say("marketplace.no_apps_in_this_category"),
        state.search ? say("marketplace.try_a_different_search") : say("marketplace.choose_another_category_from_the_sidebar"),
        icons.search,
      );
      return;
    }
    els.storeSections.innerHTML = renderSection(destinationTitle(state.destination), apps, { showHeading: false });
    bindAppActions(els.storeSections);
  }

  function renderInstalledSections() {
    const installed = filteredByDestination();
    const services = servicesSection() + webspacesSection();
    if (!installed.length && !services) {
      els.storeSections.innerHTML = emptyState(
        state.search ? say("marketplace.no_results") : say("marketplace.no_apps_installed"),
        state.search ? say("marketplace.try_a_different_search") : say("marketplace.installed_apps_appear_here"),
        icons.package,
      );
      return;
    }
    els.storeSections.innerHTML = (installed.length ? renderSection(say("marketplace.installed"), installed, { showHeading: false }) : "") + services;
    bindAppActions(els.storeSections);
  }

  function renderMediaSections() {
    if (state.mediaTab === "shops") {
      renderShopsSections();
      return;
    }
    // "My listings" is the same shelf asked a narrower question, so it is the
    // same rendering rather than a second one that could disagree with it.
    renderExploreSections();
  }

  // Four answers, and each one says which it is. An unapproved read, an index
  // that could not be reached and a market with nothing in it look identical
  // on screen unless the page insists on telling them apart.
  function renderShopsSections() {
    if (state.shopsNeedsApproval) {
      els.storeSections.innerHTML = `
        ${emptyState(
          say("marketplace.channels_need_your_approval_2"),
          state.shopsAwaitingApproval
            ? say("marketplace.approve_marketplace_requests_the_channel_list")
            : say("marketplace.marketplace_can_list_the_channels_publishing"),
          icons.package,
        )}
        <div class="store-empty-actions">
          <button type="button" class="store-pill" data-action="approve-shops">${
            state.shopsAwaitingApproval ? say("marketplace.check_again") : say("marketplace.allow_channel_list")
          }</button>
        </div>
      `;
      bindAppActions(els.storeSections);
      return;
    }
    if (state.shopsUnavailable && state.webAccess?.items) {
      els.storeSections.innerHTML = webAccessNotice()
        + emptyState(say("marketplace.channels_are_not_shown_yet"), "", icons.package);
      bindAppActions(els.storeSections);
      return;
    }
    if (state.shopsUnavailable) {
      els.storeSections.innerHTML = `${webAccessNotice()}
        ${emptyState(
          say("marketplace.channel_list_unavailable_2"),
          say("marketplace.the_on_chain_index_could_not_be_reached"),
          icons.package,
        )}
        <div class="store-empty-actions">
          <button type="button" class="store-pill" data-action="retry-shops">${say("marketplace.try_again")}</button>
        </div>
      `;
      bindAppActions(els.storeSections);
      return;
    }
    const shops = filteredShops();
    if (!shops.length) {
      els.storeSections.innerHTML = emptyState(
        state.search ? say("marketplace.no_results") : say("marketplace.no_channels_listed"),
        state.search ? say("marketplace.try_a_different_search") : say("marketplace.the_index_answered_with_no_channels"),
        icons.package,
      );
      return;
    }
    els.storeSections.innerHTML = `
      <section class="store-section">
        <div class="store-section-head">
          <h2 class="store-section-title">${say("marketplace.channels")}</h2>
        </div>
        <div class="store-row-grid">
          ${shops.map(renderShopRow).join("")}
        </div>
      </section>
    `;
    bindAppActions(els.storeSections);
  }

  function filteredShops() {
    return state.shops.filter((shop) => {
      if (!state.search) {
        return true;
      }
      return [shop.name, shop.description, shop.categories.join(" "), shop.address]
        .join(" ")
        .toLowerCase()
        .includes(state.search);
    });
  }

  // A shop card names the channel and says how much is in it. The address is
  // shown abbreviated because a channel with no name is still a channel a
  // person may recognise, and it is the only durable thing on the card.
  function renderShopRow(shop) {
    const itemLabel = say("marketplace.items_count_items", { itemsCount: shop.itemsCount });
    const categories = shop.categories
      .map((category) => `<span class="store-row-fact">${escapeHtml(titleCase(category))}</span>`)
      .join("");
    return `
      <article class="store-row store-row-static store-row-shop" data-shop="${escapeAttr(shop.address)}">
        ${shopIconHtml(shop)}
        <div class="store-row-text">
          <div class="store-row-title">${escapeHtml(shop.name || abbreviateAddress(shop.address))}</div>
          <div class="store-row-sub">${escapeHtml(shop.description || abbreviateAddress(shop.address))}</div>
          <div class="store-row-facts">
            <span class="store-row-fact">${escapeHtml(itemLabel)}</span>
            ${categories}
          </div>
        </div>
        ${shopActionButton(shop)}
      </article>
    `;
  }

  // CIDv0 or CIDv1, and nothing else. Runtime has already screened this; the
  // page screens it again because it is about to put it in a URL, and the one
  // thing that must never end up there is something the directory chose.
  function cidOrEmpty(value) {
    const cid = String(value || "").trim();
    return /^(Qm[1-9A-HJ-NP-Za-km-z]{44}|b[a-z2-7]{45,95})$/.test(cid) ? cid : "";
  }

  // A channel's own picture, read from this Home's own content store with its
  // token, like every other cover on this page.
  //
  // The glyph stays underneath for a picture that does not arrive: a CID no
  // node has yet is the ordinary case, not an error.
  function shopIconHtml(shop) {
    if (!shop.imageCid) {
      return `<span class="app-icon gradient-blue store-row-icon" aria-hidden="true">${icons.package}</span>`;
    }
    // The gradient rides along so that a picture which never arrives falls
    // back to the same tile a channel without one gets, rather than to a bare
    // glyph on nothing.
    return `<span class="app-icon app-icon-raster gradient-blue store-row-icon"><img class="app-icon-img" data-content-cid="${escapeAttr(shop.imageCid)}" alt="" draggable="false"><span class="app-icon-glyph" hidden>${icons.package}</span></span>`;
  }

  // A subscription is offered to whoever could use one, and to nobody else: a
  // channel this Home administers and one it is already subscribed to have
  // nothing to sell this person.
  //
  // An unconfirmed state offers nothing either. "Not subscribed" is the answer
  // that draws the button, so a chain that could not be read must not be
  // reported as one.
  function shopActionButton(shop) {
    const access = state.shopAccess.get(shop.address);
    if (access === "administrator") {
      return `<span class="store-row-state">${say("marketplace.yours")}</span>`;
    }
    if (access === "subscribed") {
      return `<span class="store-row-state">${say("marketplace.subscribed")}</span>`;
    }
    if (access === "none") {
      // Subscribing is a payment, and the path that makes one is not built
      // yet. The control says so rather than doing nothing when pressed.
      return `<button class="store-pill" type="button" data-action="subscribe-channel" data-shop="${escapeAttr(shop.address)}" disabled title="${say("marketplace.subscribing_isnt_available_on_this_home_yet")}">${say("marketplace.subscribe")}</button>`;
    }
    return `<span class="store-row-state">${access === "unknown" ? say("marketplace.access_unknown") : say("marketplace.checking")}</span>`;
  }


  // The chips: every kind, with how many of it this shelf holds. A kind with
  // nothing in it is shown and disabled rather than hidden, so the set a
  // person can filter by does not change shape under them.
  function renderExploreChips(counts, total) {
    const chips = [{ id: "all", title: say("marketplace.all"), count: total }]
      .concat(EXPLORE_GROUPS.map((group) => ({
        id: group.id,
        title: group.title,
        count: counts.get(group.id) || 0,
      })))
      .filter((chip) => chip.id !== "other" || chip.count > 0);
    els.mediaChips.innerHTML = chips.map((chip) => `
      <button class="chip" type="button" data-action="explore-filter" data-filter="${escapeAttr(chip.id)}"
              aria-pressed="${chip.id === state.exploreFilter ? "true" : "false"}"
              ${chip.count === 0 && chip.id !== "all" ? "disabled" : ""}>
        ${escapeHtml(chip.title)}${chip.count > 0 ? `<span class="n">${chip.count}</span>` : ""}
      </button>
    `).join("");
    bindAppActions(els.mediaChips);
  }

  // Newest first by default, and the other orders a shelf is usually asked
  // for. A price is a uint256, so it is compared as one -- never as a number
  // this app rounded on the way.
  function sortExploreListings(listings) {
    const sorted = [...listings];
    if (state.exploreSort === "title") {
      return sorted.sort((left, right) => cardTitle(left).localeCompare(cardTitle(right)));
    }
    if (state.exploreSort === "price-asc" || state.exploreSort === "price-desc") {
      const direction = state.exploreSort === "price-asc" ? 1n : -1n;
      return sorted.sort((left, right) => {
        // Either price order puts unpriced listings after all known prices, including zero.
        if (left.price === "" || right.price === "") {
          return Number(left.price === "") - Number(right.price === "");
        }
        const difference = (BigInt(left.price) - BigInt(right.price)) * direction;
        return difference === 0n ? 0 : difference < 0n ? -1 : 1;
      });
    }
    return sorted.sort((left, right) => right.publishedAt - left.publishedAt);
  }

  function cardTitle(listing) {
    const meta = listingMetadata.get(itemKey(listing));
    return (meta && meta.title) || listing.displayName;
  }

  // Keep Home listings in their own section while the catalog is unavailable
  // or still needs approval.
  function exploreSplitListings(listings) {
    if (state.mediaTab !== "explore" || (state.catalogReady && !state.catalogNeedsApproval)) {
      return { local: [], market: listings };
    }
    return {
      local: listings.filter((listing) => !listing.catalogOnly),
      market: listings.filter((listing) => listing.catalogOnly),
    };
  }

  function exploreLocalSectionMarkup(localListings) {
    if (!localListings.length) {
      return "";
    }
    return `
      <section class="section explore-local-section">
        <div class="section-head">
          <h2>${state.catalogReady ? say("marketplace.your_items") : say("marketplace.listings_on_this_home")} <span class="n">${localListings.length}</span></h2>
        </div>
        <div class="grid videos">
          ${localListings.map(renderMediaCard).join("")}
        </div>
      </section>
    `;
  }

  function renderExploreSections() {
    const marketPending = state.mediaTab === "explore" && !state.catalogReady;
    const listings = marketPending
      ? filteredMediaListings(state.mediaListings.filter((listing) => listing.accessState !== "creator"))
      : filteredMediaListings();
    const notice = shelfNotice() + (marketPending ? marketPendingMarkup(listings.length > 0) : "");
    if (marketPending && !listings.length) {
      renderExploreChips(new Map(), 0);
      els.storeSections.innerHTML = notice;
      bindAppActions(els.storeSections);
      return;
    }
    if (!listings.length) {
      // The notes ride with the empty shelf too. A person whose only item was
      // refused, or whose market still needs approval, is looking at an empty
      // surface that needs an explanation more than a full one does.
      els.storeSections.innerHTML = notice + marketNotice() + emptyState(
        state.search ? say("marketplace.no_results") : say("marketplace.no_protected_items_yet"),
        state.search ? say("marketplace.try_a_different_search") : say("marketplace.items_listed_on_this_home_appear_here"),
        icons.media,
      );
      bindAppActions(els.storeSections);
      return;
    }
    const sorted = sortExploreListings(listings);
    const { local: localShelf, market: marketShelf } = exploreSplitListings(sorted);
    const counts = new Map();
    for (const listing of sorted) {
      const id = exploreGroupId(listing);
      counts.set(id, (counts.get(id) || 0) + 1);
    }
    renderExploreChips(counts, sorted.length);
    const filteredLocalShelf = state.exploreFilter === "all"
      ? localShelf
      : localShelf.filter((listing) => exploreGroupId(listing) === state.exploreFilter);
    const groups = groupExploreListings(marketShelf)
      .filter((group) => state.exploreFilter === "all" || group.id === state.exploreFilter);
    if (!groups.length && !filteredLocalShelf.length) {
      els.storeSections.innerHTML = notice + marketNotice() + emptyState(
        say("marketplace.nothing_of_that_kind"),
        say("marketplace.this_shelf_holds_nothing_in_the_kind_you"),
        icons.media,
      );
      bindAppActions(els.storeSections);
      return;
    }
    // A group opened from its own "More" link shows everything it has.
    const opened = groups.find((group) => group.id === state.exploreGroup);
    if (opened) {
      els.storeSections.innerHTML = `
        ${notice}
        <section class="section">
          <div class="section-head">
            <h2>${escapeHtml(opened.title)} <span class="n">${opened.listings.length}</span></h2>
            <button type="button" class="store-see-all" data-action="explore-all">${say("marketplace.all_items")}</button>
          </div>
          <div class="grid ${escapeAttr(opened.shape === "page" ? "docs" : "videos")}">
            ${opened.listings.map(renderMediaCard).join("")}
            ${state.mediaTab === "mine" ? addCardTile(opened.id) : ""}
          </div>
        </section>
      `;
      bindAppActions(els.storeSections);
      requestListingMetadata(opened.listings);
      return;
    }
    const arriving = state.mediaTab === "explore" && state.catalogLoading;
    const localSection = exploreLocalSectionMarkup(filteredLocalShelf);
    els.storeSections.innerHTML = notice + marketNotice() + localSection + groups.map((group) => `
      <section class="section">
        <div class="section-head">
          <h2>${escapeHtml(group.title)} <span class="n">${group.listings.length}</span></h2>
          ${group.listings.length > group.limit
            ? `<button type="button" class="store-see-all" data-action="explore-more" data-group="${escapeAttr(group.id)}">${say("marketplace.see_all")}</button>`
            : ""}
        </div>
        <div class="grid ${escapeAttr(group.shape === "page" ? "docs" : "videos")}">
          ${group.listings.slice(0, group.limit).map(renderMediaCard).join("")}
          ${arriving && group.listings.length < group.limit
            ? skeletonCards(group.shape, group.limit - group.listings.length)
            : ""}
          ${state.mediaTab === "mine" && group.listings.length <= group.limit ? addCardTile(group.id) : ""}
        </div>
      </section>
    `).join("");
    bindAppActions(els.storeSections);
    requestListingMetadata(filteredLocalShelf.concat(groups.flatMap(group => group.listings.slice(0, group.limit))));
  }

  // The end of a section in My listings: where a new item of that kind comes
  // from. Explore is other people's shelf and offers no such thing -- adding
  // to it means buying, not minting.
  //
  // Making one is Creator's job, not this app's, so the tile launches Creator
  // through Home exactly as any other launch does. It is offered only when
  // Creator is actually installed and launchable -- a tile that opens nothing
  // is worse than a tile that is not there, so when it cannot launch it says
  // what is missing instead.
  function addCardTile(groupId) {
    const noun = {
      videos: say("marketplace.a_video"),
      musics: "audio",
      documents: say("marketplace.a_document"),
      images: say("marketplace.an_image"),
      other: say("marketplace.an_item"),
    }[groupId] || say("marketplace.an_item");
    const creator = state.apps.find((app) => app.id === CREATOR_CAPSULE_ID);
    if (!creator || !creator.launchable || !creator.launchTarget) {
      return `
        <div class="add-tile">
          <span class="plus">${spriteIcon("i-plus", "", "width:20px;height:20px;stroke-width:2")}</span>
          <strong>${say("marketplace.add_noun", { noun: escapeHtml(noun) })}</strong><span>${say("marketplace.creator_isnt_installed_on_this_home")}</span>
        </div>
      `;
    }
    return `
      <button class="add-tile" type="button" data-action="open-creator">
        <span class="plus">${spriteIcon("i-plus", "", "width:20px;height:20px;stroke-width:2")}</span>
        <strong>${say("marketplace.add_noun", { noun: escapeHtml(noun) })}</strong><span>${say("marketplace.protect_and_list_a_new_one_in_creator")}</span>
      </button>
    `;
  }

  // Keep catalog status separate from listings already verified by this Home.
  // With no listing to draw this is the whole shelf, so it asks for web access.
  function marketPendingMarkup(hasLocalListings) {
    const asks = hasLocalListings ? "" : webAccessNotice();
    if (state.catalogFailed && !state.catalogLoading && state.webAccess?.items) {
      return hasLocalListings ? "" : asks + emptyState(
        say("marketplace.other_peoples_items_are_not_shown_yet"),
        say("marketplace.your_own_items_are_in_my_listings"),
        icons.media,
      );
    }
    if (state.catalogFailed && !state.catalogLoading) {
      return `${asks}
        <div class="market-unreachable" role="status">
          ${emptyState(
            say("marketplace.couldnt_reach_the_market"),
            say("marketplace.try_again_to_load_the_public_catalog"),
            icons.media,
          )}
        </div>
        <div class="store-empty-actions">
          <button type="button" class="store-pill" data-action="retry-market">${say("marketplace.try_again")}</button>
        </div>
      `;
    }
    const loading = `<p class="sr-only" role="status">${say("marketplace.loading_the_market")}</p>`;
    if (hasLocalListings) {
      return loading;
    }
    return `
      ${loading}
      <section class="section" aria-hidden="true">
        <div class="grid videos">${skeletonCards("video", EXPLORE_ROW_LIMIT)}</div>
      </section>
    `;
  }

  // A market that needs approval answers with nothing, and Explore keeps
  // this Home's own items -- which look exactly like a market with nothing
  // else in it unless it says so.
  function marketNotice() {
    if (state.mediaTab !== "explore" || !state.catalogLoaded) {
      return webAccessNotice();
    }
    if (state.catalogNeedsApproval) {
      return `${webAccessNotice()}
        <section class="store-catalog-approval" aria-labelledby="catalog-approval-title">
          <h2 id="catalog-approval-title" class="store-catalog-approval-title">${say("marketplace.allow_elacity_marketplace_catalog_access")}</h2>
          <p class="store-catalog-approval-copy">
            ${say("marketplace.approve_marketplace_requests_the_channel_list_2")}
          </p>
          <div class="store-empty-actions">
            <button type="button" class="btn btn-primary" data-action="open-inbox">${say("marketplace.open_inbox")}</button>
            <button type="button" class="store-pill" data-action="retry-market">${say("marketplace.check_again")}</button>
          </div>
        </section>
      `;
    }
    return webAccessNotice();
  }

  // A card that is on its way, in the shape the real one will take.
  //
  // The design's own skeleton: the shelf keeps its layout while it fills, so
  // nothing jumps once the items arrive.
  function skeletonCards(shape, count) {
    const frame = shape === "page" ? "height:236px" : "aspect-ratio:16/9";
    return Array.from({ length: count }, () => `
      <div class="card skeleton ${shape === "page" ? "doc" : "video"}" aria-hidden="true">
        <div class="thumb" style="${frame}"></div>
        <div class="card-body" style="gap:8px">
          <div class="bar" style="width:80%"></div>
          <div class="bar" style="width:55%"></div>
        </div>
        <div style="padding:8px 16px 16px"><div class="bar" style="width:40%"></div></div>
      </div>
    `).join("");
  }

  // One section per kind, and a section only when it has something in it. An
  // empty "Musics" heading tells a person nothing except that this app knows
  // the word.
  function groupExploreListings(listings) {
    return EXPLORE_GROUPS
      .map((group) => ({
        id: group.id,
        title: group.title,
        shape: group.shape,
        limit: group.limit || EXPLORE_ROW_LIMIT,
        listings: listings.filter((listing) => exploreGroupId(listing) === group.id),
      }))
      .filter((group) => group.listings.length > 0);
  }

  // The first section that claims this item's MIME. Order decides: "Other"
  // matches everything and is last, so it only ever gets what nothing else
  // wanted.
  function exploreGroupFor(listing) {
    const mime = String(listing.mimeType || "").toLowerCase();
    return EXPLORE_GROUPS.find((group) => group.matches(mime)) || EXPLORE_GROUPS[EXPLORE_GROUPS.length - 1];
  }

  function exploreGroupId(listing) {
    return exploreGroupFor(listing).id;
  }

  // The state badge, top right, and only when there is something to say. An
  // item someone else listed and can still sell wears nothing.
  function stateBadge(listing) {
    if (listing.accessState === "creator") {
      return { label: say("marketplace.listed_by_you"), tone: "own" };
    }
    if (listing.accessState === "purchased") {
      return { label: ownedLabel(listing), tone: "owned" };
    }
    if (isSoldOut(listing)) {
      return { label: say("marketplace.sold_out"), tone: "gone" };
    }
    return null;
  }

  // What this Home actually holds of an item it bought. Only a row with a
  // mint of this Home's own -- its own listing, or an adopted purchase -- has
  // a copy in the Library. A bought market item without one is `pending`
  // when it can open here (Download copy adopts it), `foreign` when it opens
  // only on ela.city, and `unlearned` until this page reads its listing.
  function ownedHolding(listing) {
    if (listing.accessState !== "purchased") {
      return "";
    }
    if (!listing.catalogOnly) {
      return "library";
    }
    const readability = marketAssetReadability.get(catalogLedgerKey(listing));
    if (readability === "verified" || readability === "unverified") {
      return "pending";
    }
    return readability === "foreign" ? "foreign" : "unlearned";
  }

  // "In your library" is a promise that the Library shows the item, so only
  // a copy this Home holds wears it. Every other bought item is "Purchased".
  function ownedLabel(listing) {
    return ownedHolding(listing) === "library" ? say("marketplace.in_your_library") : say("marketplace.purchased");
  }

  // Who listed the item, shortened. A seller is a public chain fact; the
  // buyer's own account never reaches this page.
  function sellerByline(listing) {
    if (listing.accessState === "creator") {
      return say("marketplace.by_you");
    }
    return listing.sellerAddress ? say("marketplace.by_abbreviate_address", { abbreviateAddress: abbreviateAddress(listing.sellerAddress) }) : "";
  }

  // Nothing left to sell. Read from the quantity Runtime published, as a
  // string, because a uint256 is not a number this app may hold.
  function isSoldOut(listing) {
    if (uint256Decimal(listing.quantity) !== "0") {
      return false;
    }
    // Free (no-sale / channel-access) listings are minted with 0 copies and 0 price.
    return !(listing.price !== undefined && listing.price !== null && listing.price !== "" && uint256Decimal(listing.price) === "0");
  }

  // A price, short enough for a card and still exactly itself.
  //
  // The design shows "100K units" and "10¹⁷ units", so long values are
  // shortened -- but only when the short form is EXACT. 100000 is exactly
  // 100K; 123456 is not 123.5K, so it stays 123456. A price a person reads is
  // either the price or it is a lie, and the full value is on the element for
  // anything that needs it.
  function compactUnits(decimal) {
    const digits = String(decimal || "0");
    // A clean power of ten says itself best as one, once it is long enough
    // that a suffix would still leave a wall of zeros.
    if (digits.length > 9 && /^10*$/.test(digits)) {
      return `10${superscript(digits.length - 1)}`;
    }
    for (const [suffix, zeros] of [["T", 12], ["B", 9], ["M", 6], ["K", 3]]) {
      if (digits.length > zeros && /^0+$/.test(digits.slice(-zeros))) {
        const head = digits.slice(0, -zeros);
        // A head longer than this is not shorter than the number it replaced.
        if (head.length <= 4) {
          return `${head}${suffix}`;
        }
      }
    }
    return digits;
  }

  function superscript(value) {
    const glyphs = "⁰¹²³⁴⁵⁶⁷⁸⁹";
    return String(value)
      .replace("-", "⁻")
      .replace(/[0-9]/g, (digit) => glyphs[Number(digit)]);
  }

  // One item, as a card.
  //
  // Six states, and each one says which it is rather than leaving a person to
  // work it out from what is missing: someone else's listing to buy, one this
  // Home listed, one it already holds, one with nothing left to sell, a
  // purchase still running, and a card whose metadata has not arrived yet.
  // One item, as a card.
  //
  // This is `media-studio.html`'s `videoCard` and `docCard`, kept in its own
  // class names and structure so the next change can be diffed against the
  // design instead of translated out of it. What differs is data and actions:
  // the values come from Runtime's listing, and every control carries the
  // `data-action` this app already answers.
  function renderMediaCard(listing) {
    const kind = exploreGroupFor(listing).shape === "page" ? "doc" : "video";
    const mint = escapeAttr(listing.mintId);
    const state = cardStateName(listing);
    const meta = listingMetadata.get(itemKey(listing));
    const title = (meta && meta.title) || listing.displayName;
    const cover = meta && meta.coverCid ? escapeAttr(meta.coverCid) : "";
    const freeNoSale = listing.quantity !== undefined && listing.quantity !== null && listing.quantity !== ""
      && uint256Decimal(listing.quantity) === "0"
      && listing.price !== undefined && listing.price !== null && listing.price !== ""
      && uint256Decimal(listing.price) === "0";
    const stock = freeNoSale ? say("marketplace.channel_access") : say("marketplace.uint256decimal_available", { uint256Decimal: escapeHtml(uint256Decimal(listing.quantity)) });
    const seller = listing.accessState === "creator" ? ` ${say("marketplace.by_you_2")}` : "";
    if (kind === "doc") {
      const thumb = cover
        ? `<img class="page app-icon-img" data-content-cid="${cover}" alt="" data-cover="pending">`
        : "";
      return `
      <article class="card doc store-row-media" data-mint="${mint}" data-id="${escapeAttr(itemKey(listing))}" data-state="${escapeAttr(state)}">
        <div class="thumb app-icon-raster${cover ? " thumb-pending" : ""}">
          ${thumb}
          <div class="page-fallback app-icon-glyph"${cover ? " hidden" : ""}><b>${escapeHtml(title)}</b><i></i><i></i><i></i><i></i></div>
          <span class="tag left">${escapeHtml(formatBadge(listing))}</span>
          ${statusTag(state, listing)}
        </div>
        <div class="card-body">
          <h3 class="card-title" title="${escapeAttr(title)}">${escapeHtml(title)}</h3>
          <div class="card-meta">${state === "owned" ? escapeHtml(sellerByline(listing) || ownedLabel(listing)) : `${stock}${seller}`}</div>
          <div class="card-progress">${buyStateNoteMarkup(listing)}</div>
        </div>
        <div class="card-foot">
          ${priceBlock(listing, state)}
          <div class="card-actions">${cardActions(listing, state, "btn-sm", true)}</div>
        </div>
      </article>`;
    }
    const thumb = cover
      ? `<img class="app-icon-img" data-content-cid="${cover}" alt="" data-cover="pending">`
      : "";
    // An image is looked at, not played, so the control over it says so.
    const previewIcon = exploreGroupId(listing) === "images" ? "i-eye" : "i-play";
    // Only a mint this Home holds opens here; a bought market item without
    // one has nothing for the play control to open.
    const play = (state === "owned" || state === "mine") && !listing.catalogOnly
      ? `<button class="play" type="button" data-action="open-media" data-mint="${mint}" aria-label="${say("marketplace.open_title", { title: escapeAttr(title) })}">${spriteIcon(previewIcon, "fill", "width:22px;height:22px")}</button>`
      : "";
    return `
    <article class="card video store-row-media" data-mint="${mint}" data-id="${escapeAttr(itemKey(listing))}" data-state="${escapeAttr(state)}">
      <div class="thumb app-icon-raster${cover ? " thumb-pending" : ""}">
        ${thumb}
        <div class="video-fallback app-icon-glyph"${cover ? " hidden" : ""}>${spriteIcon("i-media")}</div>
        <span class="tag left">${escapeHtml(formatBadge(listing))}</span>
        ${statusTag(state, listing)}
        ${play}
      </div>
      <div class="card-body">
        <h3 class="card-title" title="${escapeAttr(title)}">${escapeHtml(title)}</h3>
        <div class="card-meta mono" title="${escapeAttr(listing.displayName)}">${escapeHtml(mediaCardSubtitle(listing, title))}</div>
        <div class="card-progress">${buyStateNoteMarkup(listing)}</div>
      </div>
      <div class="card-foot">
        <div>${priceBlock(listing, state)}${state === "owned" ? "" : `<div class="stock">${stock}</div>`}</div>
        <div class="card-actions">${cardActions(listing, state)}</div>
      </div>
    </article>`;
  }

  // The line under the title, which must never repeat it.
  //
  // For an item this Home holds, that line is the file name in mono: it says
  // WHICH copy you are looking at, since two mints of one title are one title
  // and two files, and it differs from the title because the title comes from
  // the published document.
  //
  // An item known only to the index has no file name -- its `name` IS the
  // title -- so the line would echo the title and say nothing. It says who is
  // selling it and how many are left instead, which is what a card about
  // someone else's item is otherwise missing. A bought item keeps who listed
  // it and drops the stock: how many are left is a buyer's question, and
  // this person already bought.
  function mediaCardSubtitle(listing, title) {
    const fileName = listing.displayName;
    if (fileName && fileName !== title) {
      return listing.codecs ? `${fileName} · ${listing.codecs}` : fileName;
    }
    const seller = sellerByline(listing);
    if (listing.accessState === "purchased") {
      return seller || ownedLabel(listing);
    }
    const freeNoSale = listing.quantity !== undefined && listing.quantity !== null && listing.quantity !== ""
      && uint256Decimal(listing.quantity) === "0"
      && listing.price !== undefined && listing.price !== null && listing.price !== ""
      && uint256Decimal(listing.price) === "0";
    const stock = freeNoSale ? say("marketplace.channel_access") : say("marketplace.uint256decimal_available", { uint256Decimal: uint256Decimal(listing.quantity) });
    return seller ? `${stock} · ${seller}` : stock;
  }

  // The design's four card states, named from what Runtime says.
  function cardStateName(listing) {
    if (listing.accessState === "purchased") {
      return "owned";
    }
    if (listing.accessState === "creator") {
      return "mine";
    }
    if (listing.price === "" || listing.accessState === "price_unavailable") {
      return "unavailable";
    }
    return isSoldOut(listing) ? "soldout" : "default";
  }

  function statusTag(state, listing) {
    if (state === "mine") {
      return `<span class="tag right mine">${say("marketplace.listed_by_you")}</span>`;
    }
    if (state === "owned") {
      return `<span class="tag right owned">${escapeHtml(ownedLabel(listing))}</span>`;
    }
    if (state === "soldout") {
      return `<span class="tag right sold">${say("marketplace.sold_out")}</span>`;
    }
    return "";
  }

  function priceBlock(listing, state) {
    if (state === "owned") {
      return `<div class="price owned">✓ ${escapeHtml(ownedLabel(listing))}</div>`;
    }
    if (listing.price === "" || listing.accessState === "price_unavailable") {
      return `<div class="price sold">${say("marketplace.price_unavailable")}</div>`;
    }
    const zeroQuantity = listing.quantity === "0x0" || listing.quantity === "0" || listing.quantity === 0;
    const zeroPrice = listing.price === "0x0" || listing.price === "0" || listing.price === 0;
    if (zeroQuantity && zeroPrice) {
      return `<div class="price">${say("marketplace.free")}</div>`;
    }
    const money = formatMoney(listing);
    return `<div class="price${state === "soldout" ? " sold" : ""}" title="${escapeAttr(money.title)}">${escapeHtml(money.value)}${money.unit ? ` <small>${escapeHtml(money.unit)}</small>` : ""}</div>`;
  }

  // A price a person can read.
  //
  // The listing carries a uint256 and the address it is priced in; this Home
  // says how many decimals that address has and what it is called. The
  // scaling is integer arithmetic on the digits -- a price is never put
  // through a float, which is why this shifts a decimal point by hand rather
  // than dividing.
  //
  // A token this Home does not know is shown in base units, and its address
  // is named in the title. That is useless to read and honest, which is the
  // right way round: inventing decimals would turn an unknown price into a
  // confident wrong one. The native token (the zero address) is the one
  // exception, because its decimals are the chain's, not a contract's.
  function formatMoney(listing) {
    if (listing.price === "") {
      return { value: say("marketplace.price_unavailable"), unit: "", title: "" };
    }
    const full = uint256Decimal(listing.price);
    const payToken = String(listing.payToken || "").toLowerCase();
    // The zero address is the chain's native token: 18 decimals whether or
    // not this Home's table lists it, named by the table when it does.
    const token = payTokens.get(payToken)
      || (payToken === NATIVE_PAY_TOKEN ? { symbol: "native", decimals: 18 } : null);
    if (!token) {
      return { value: compactUnits(full), unit: "units", title: say("marketplace.full_base_units_of_pay_token", { full, payToken }) };
    }
    const exact = trimZeros(shiftDecimal(full, token.decimals));
    const shown = readableAmount(exact);
    const mark = CURRENCY_MARKS[token.symbol.toUpperCase()];
    // A token with a mark of its own wears it, which is both shorter and what
    // a person recognises. One without keeps its name beside the number.
    return mark
      ? { value: `${mark}${shown}`, unit: "", title: `${exact} ${token.symbol}` }
      : { value: shown, unit: token.symbol, title: `${exact} ${token.symbol}` };
  }

  // The pay token's symbol, when this Home's table names it.
  function payTokenSymbol(payToken) {
    return payTokens.get(String(payToken || "").toLowerCase())?.symbol || "";
  }

  // `digits` divided by 10^decimals, exactly, as a decimal string. No
  // division and no Number: the point is moved through the digit string.
  function shiftDecimal(digits, decimals) {
    const value = String(digits || "0");
    if (decimals <= 0) {
      return value;
    }
    if (value.length <= decimals) {
      return `0.${value.padStart(decimals, "0")}`;
    }
    return `${value.slice(0, value.length - decimals)}.${value.slice(value.length - decimals)}`;
  }

  // An amount a card can hold, written the way token prices are written.
  //
  // A token with eighteen decimals makes very small prices very long:
  // 0.0000000000001 ETH is thirteen leading zeros, unreadable and wider than
  // the card. The run of zeros is counted instead of printed -- 0.0₁₃1 --
  // which is what Uniswap, DexScreener and CoinGecko all do, so a person who
  // has seen a token price before already reads it.
  //
  // Nothing is rounded and nothing is dropped: the subscript is a count, not
  // an approximation, and the exact amount stays on the element as well.
  function readableAmount(exact) {
    const value = String(exact || "0");
    if (!value.startsWith("0.")) {
      return value;
    }
    const fraction = value.slice(2);
    const leadingZeros = fraction.length - fraction.replace(/^0+/, "").length;
    // Two zeros are shorter written out than counted.
    if (leadingZeros < 3) {
      return value;
    }
    return `0.0${subscript(leadingZeros)}${fraction.replace(/^0+/, "")}`;
  }

  function subscript(value) {
    const glyphs = "₀₁₂₃₄₅₆₇₈₉";
    return String(value).replace(/[0-9]/g, (digit) => glyphs[Number(digit)]);
  }

  // Trailing zeros after a decimal point say nothing. A whole number keeps no
  // point at all.
  function trimZeros(value) {
    if (!value.includes(".")) {
      return value;
    }
    return value.replace(/0+$/, "").replace(/\.$/, "");
  }

  // The last copy can sell while its purchase is still settling. Keep the
  // controls for that purchase. A decline supersedes an older shelf read.
  function cardActions(listing, state, size = "", overflow = false) {
    if (!listing.catalogOnly && listing.accessState === "available") {
      const pending = pendingMediaBuys.get(listing.mintId);
      if (pending ? pending.kind !== "declined" : listing.purchaseInFlight) {
        return mediaActionButton(listing, size);
      }
    }
    if (state === "soldout") {
      return `<button class="btn btn-ghost ${size}" type="button" disabled>${say("marketplace.sold_out")}</button>`;
    }
    if (state === "unavailable") {
      return catalogActionButton(listing, size);
    }
    // Share and Download both answer to a mint this Home holds. A catalog
    // item known only to the index has none, so it offers neither -- only
    // the Buy that reaches it through the market path below.
    const secondary = !listing.catalogOnly && (state === "mine" || state === "owned")
      ? cardSecondaryActions(listing, state, size, overflow)
      : "";
    return `${secondary}${mediaActionButton(listing, size)}`;
  }

  // The same two things either way: the link a creator passes on, and the
  // rebuild anyone holding a copy may ask for.
  //
  // A document card has less room beside a taller page, so the design folds
  // them behind one control there and shows them plainly on a video. The
  // actions are identical; only how many buttons they occupy differs.
  function cardSecondaryActions(listing, state, size, overflow) {
    const mint = escapeAttr(listing.mintId);
    const downloading = pendingDownloads.has(listing.mintId);
    const share = state === "mine";
    if (!overflow) {
      return `${share
        ? `<button class="btn btn-icon ${size}" type="button" data-action="share-listing" data-mint="${mint}" aria-label="${say("marketplace.share_listing")}">${spriteIcon("i-share", "", "width:17px;height:17px")}</button>`
        : ""}
        <button class="btn btn-icon ${size}" type="button" data-action="download-copy" data-mint="${mint}" aria-label="${say("marketplace.download")}"${downloading ? " disabled aria-busy=\"true\"" : ""}>${spriteIcon("i-download", "", "width:17px;height:17px")}</button>`;
    }
    return `
      <div class="menu">
        <button class="btn btn-icon ${size}" type="button" data-action="card-menu" data-mint="${mint}"
                aria-label="${say("marketplace.more_actions")}" aria-haspopup="menu" aria-expanded="false">${spriteIcon("i-more", "fill", "width:16px;height:16px")}</button>
        <ul class="menu-list" role="menu" hidden>
          ${share
            ? `<li><button role="menuitem" type="button" data-action="share-listing" data-mint="${mint}">${say("marketplace.sprite_icon_share", { spriteIcon: spriteIcon("i-share", "", "width:15px;height:15px") })}</button></li>`
            : ""}
          <li><button role="menuitem" type="button" data-action="download-copy" data-mint="${mint}"${downloading ? " disabled aria-busy=\"true\"" : ""}>${say("marketplace.sprite_icon_download", { spriteIcon: spriteIcon("i-download", "", "width:15px;height:15px") })}</button></li>
        </ul>
      </div>`;
  }

  // An icon from the design's own sprite, drawn the way the design draws it.
  function spriteIcon(id, extraClass = "", style = "") {
    return `<svg class="icon ${extraClass}"${style ? ` style="${escapeAttr(style)}"` : ""} aria-hidden="true"><use href="#${escapeAttr(id)}"/></svg>`;
  }

  // Reads each item's published metadata document from this Home's own node,
  // once, and redraws when they arrive.
  //
  // Asked for after the shelf has rendered rather than before: a person should
  // see their items immediately with the file names Runtime already sent, and
  // gain the titles and covers a moment later. A document that never arrives
  // costs a cover, never a row.
  async function requestListingMetadata(listings) {
    const pending = listings.filter((listing) =>
      listing.metadataCid && itemKey(listing) && !listingMetadata.has(itemKey(listing))
      && !listingMetadataAsked.has(itemKey(listing)));
    if (!pending.length) {
      return;
    }
    for (const listing of pending) {
      listingMetadataAsked.add(itemKey(listing));
    }
    const found = await Promise.all(pending.map(async (listing) => {
      // A document this Home cannot read is a cover it does not show.
      const document = await contentReader.json(listing.metadataCid, "metadata.json");
      return document ? { key: itemKey(listing), ...metadataFacts(document) } : null;
    }));
    let learned = false;
    for (const entry of found) {
      if (entry && entry.key && (entry.title || entry.coverCid)) {
        listingMetadata.set(entry.key, entry);
        learned = true;
      }
    }
    if (learned) {
      render();
    }
  }

  // The two things this shelf takes from a published metadata document, each
  // bounded and screened. Everything else in that document is ignored here:
  // what an item costs and who may open it are Runtime's answers.
  function metadataFacts(document) {
    const source = document && typeof document === "object" ? document : {};
    const name = typeof source.name === "string" ? source.name.trim() : "";
    // `ipfs://<cid>` is what this Home writes for a cover it published. A
    // document naming anything else -- an http URL, a path, a data URI -- gets
    // no cover rather than a fetch this app was told to make.
    const image = typeof source.image === "string" ? source.image.trim() : "";
    const coverCid = image.startsWith("ipfs://") ? cidOrEmpty(image.slice("ipfs://".length)) : "";
    return {
      title: name.slice(0, MAX_LISTING_TITLE_CHARS),
      coverCid,
    };
  }

  // Two facts belong above the shelf, and only when they are true: Runtime
  // sent more items than it will list, and this app refused a row it could not
  // read. A refused row is the app's own limitation, so it says so plainly
  // rather than describing the item.
  function shelfNotice() {
    const notes = [];
    if (state.mediaTruncated) {
      notes.push(say("marketplace.showing_the_first_max_runtime_custody", { max_runtime_custody_listings: MAX_RUNTIME_CUSTODY_LISTINGS }));
    }
    if (state.mediaRejected > 0) {
      notes.push(say("marketplace.media_rejected_items_could_not_be_read_and", { mediaRejected: state.mediaRejected }));
    }
    return notes.length ? `<p class="store-inline-note">${escapeHtml(notes.join(" "))}</p>` : "";
  }

  // Explore is the market: everything the index knows, with this Home's own
  // items among them rather than instead of them. My listings is this Home's
  // own, from its own records, and never asks the index anything.
  function exploreSourceItems() {
    if (state.mediaTab === "mine") {
      return state.mediaListings.filter((listing) => listing.accessState === "creator");
    }
    if (!state.catalog.length) {
      return state.mediaListings;
    }
    // An asset this Home holds a listing for is shown from that listing: it
    // knows the availability, the purchase in flight and the viewer its kind
    // names, none of which an index can answer.
    const held = new Set(state.mediaListings.map((listing) => listing.mintId));
    return state.mediaListings.concat(
      state.catalog.filter((item) => !item.mintId || !held.has(item.mintId)),
    );
  }

  function filteredMediaListings(source = exploreSourceItems()) {
    return source.filter((listing) => {
      if (!state.search) {
        return true;
      }
      // What a person can see is what they can search for. The price is
      // matched as it is shown as well as in full, so typing what is on the
      // card finds the card.
      const money = formatMoney(listing);
      const haystack = [
        listing.displayName,
        listing.mimeType,
        listing.codecs || "",
        say("marketplace.quantity_uint256decimal", { uint256Decimal: uint256Decimal(listing.quantity) }),
        listing.accessState === "purchased" ? ownedLabel(listing) : money.value,
        money.title && say("marketplace.price_value_title", { value: money.value, title: money.title }),
        listing.payToken,
        listing.accessState,
      ].join(" ").toLowerCase();
      return haystack.includes(state.search);
    });
  }

  function renderSection(title, apps, { seeAllDestination, showHeading = true } = {}) {
    const seeAll = seeAllDestination && apps.length
      ? `<button type="button" class="store-see-all" data-action="see-all" data-destination="${escapeAttr(seeAllDestination)}" aria-label="${say("marketplace.see_all_title", { title: escapeAttr(title) })}">${say("marketplace.see_all_2")}</button>`
      : "";
    return `
      <section class="store-section">
        ${showHeading ? `<div class="store-section-head">
          <h2 class="store-section-title">${escapeHtml(title)}</h2>
          ${seeAll}
        </div>` : ""}
        <div class="store-row-grid">
          ${apps.map(renderAppRow).join("")}
        </div>
      </section>
    `;
  }

  function updateInstalledBadge() {
    const count = state.apps.filter((app) => app.installed).length;
    els.installedBadge.textContent = String(count);
    els.installedBadge.classList.toggle("hidden", count === 0);
  }

  function renderAppRow(app) {
    return `
      <article class="store-row" data-action="${app.modelCid ? "model-detail" : "detail"}" data-app="${escapeAttr(app.id)}" tabindex="0" aria-label="${escapeAttr(app.name)}" aria-description="${say("marketplace.enter_shows_more")}">
        ${appIconHtml(app, "store-row-icon")}
        <div class="store-row-text">
          <div class="store-row-title">${escapeHtml(app.name)}</div>
          ${rowSubtitle(app) ? `<div class="store-row-sub">${escapeHtml(rowSubtitle(app))}</div>` : ""}
        </div>
        ${actionButton(app)}
      </article>
    `;
  }

  function buyStateNoteMarkup(listing) {
    const readyAt = listing.catalogOnly ? finalityWatch.pendingReadyAt(catalogLedgerKey(listing)) : null;
    if (readyAt !== null) {
      return `<span class="store-row-fact store-row-buy-note" data-finality-ready-at="${escapeAttr(readyAt)}">${escapeHtml(finalityCopy(readyAt, Date.now()))}</span>`;
    }
    const buyState = pendingMediaBuys.get(listing.mintId);
    const note = buyState
      ? buyStateNote(buyState)
      : (listing.accessState === "available" && listing.purchaseInFlight
        ? say("marketplace.a_purchase_of_this_is_already_under_way")
        : "");
    return note ? `<span class="store-row-fact store-row-buy-note">${escapeHtml(note)}</span>` : "";
  }

  function mediaKindWord(mimeType) {
    const type = String(mimeType || "").toLowerCase();
    return type.startsWith("video/") ? say("marketplace.video") : type.startsWith("audio/") ? say("marketplace.music")
      : type.startsWith("image/") ? say("marketplace.picture") : say("marketplace.document");
  }

  function mediaSubtitle(listing) {
    return listing.codecs
      ? `${listing.mimeType} • ${listing.codecs}`
      : listing.mimeType;
  }

  function mediaActionButton(listing, size = "") {
    // A catalog item has no mint to buy or resume against: it reaches a
    // purchase through the market path, one offer sheet at a time.
    if (listing.catalogOnly) {
      return catalogActionButton(listing, size);
    }
    const mint = escapeAttr(listing.mintId);
    const buyState = listing.accessState === "available" ? pendingMediaBuys.get(listing.mintId) : null;
    // A purchase Runtime is still holding, from a visit this page does not
    // remember. Pressing Continue resumes that attempt rather than starting a
    // second one, and the terms it was started on are already fixed by the
    // record, so it does not ask for them again.
    if (!buyState && listing.accessState === "available" && listing.purchaseInFlight) {
      return `<button class="btn btn-primary ${size}" type="button" data-action="resume-buy" data-mint="${mint}">${say("marketplace.continue")}</button>`;
    }
    if (buyState) {
      if (buyState.kind === "declined") {
        return `<button class="btn btn-primary ${size}" type="button" data-action="buy-media" data-mint="${mint}">${say("marketplace.buy_again")}</button>`;
      }
      // A wallet request can outlast polling. Keep both actions available.
      const checkAgain = buyState.paused
        ? `<button class="btn btn-primary ${size}" type="button" data-action="resume-buy" data-mint="${mint}">${say("marketplace.check_status")}</button>`
        : "";
      if (buyState.awaitsPerson) {
        return `<button class="btn btn-primary ${size}" type="button" data-action="open-wallet" data-mint="${mint}">${say("marketplace.approve_in_wallet")}</button>${checkAgain}`;
      }
      if (buyState.feeReplacementEffectId) {
        return `${checkAgain}<button class="btn btn-ghost ${size}" type="button" data-action="replace-buy-hash" data-mint="${mint}">${say("marketplace.replacement_hash")}</button>`;
      }
      if (checkAgain) return checkAgain;
      return `<button class="btn btn-ghost ${size}" type="button" data-action="buy-media" data-mint="${mint}" disabled aria-busy="true">${escapeHtml(buyStateLabel(buyState))}</button>`;
    }
    // The one control that acts on the item itself. What surrounds it -- the
    // creator's link, the rebuild of a copy already owned -- is added by
    // `cardActions`, so this stays the answer to one question: what does
    // pressing the main button do for whoever is looking?
    // A listing this Home holds and this person has not bought may still be
    // granted to them by the chain (a channel subscription): the card asks
    // the same access watch a catalog card does, and acts on its own mint.
    if (listing.accessState === "available" && listing.ledger) {
      return catalogActionButton(listing, size);
    }
    // What the button does, said plainly. The design calls it "Get"; this
    // says "Buy", because it spends money and the word should say so.
    const action = listing.accessState === "available" ? "buy-media" : "open-media";
    const label = listing.accessState === "available" ? say("marketplace.buy") : say("marketplace.open");
    return `<button class="btn btn-primary ${size}" type="button" data-action="${escapeAttr(action)}" data-mint="${mint}">${label}</button>`;
  }

  // A catalog item's control: the chain's own key, never a mint, and never an
  // account. `purchased`/`creator` reuse the state a market purchase now
  // reports (Task 8); a foreign asset never gets a local mint to open through,
  // so its card says where it does open instead of offering a dead control.
  // A row whose readability this page has not learned yet neither guesses
  // "Open" nor stays silent -- it offers to find out first. A bought row also
  // offers Details: what the item is, read from its own listing, which is
  // all a person can see of an item that has no copy on this Home.
  function catalogActionButton(listing, size) {
    const key = catalogLedgerKey(listing);
    // The watch reads the item on the market's chain. A listing of this
    // Home's on another chain is another item (T8-M2), whatever that answer
    // says, so it keeps its own Buy.
    const answered = listing.mintId ? accessWatch.listing(key) : null;
    const otherChain = Boolean(answered && answered.item && listing.chainNamespace
      && answered.item.chainNamespace !== listing.chainNamespace);
    const freeNoSale = listing.quantity !== undefined && listing.quantity !== null && listing.quantity !== ""
      && uint256Decimal(listing.quantity) === "0"
      && listing.price !== undefined && listing.price !== null && listing.price !== ""
      && uint256Decimal(listing.price) === "0";
    const channelAccess = freeNoSale
      ? (state.shopAccess?.get(listing.ledger) || state.shopAccess?.get(String(listing.ledger || "").toLowerCase()) || "")
      : "";
    return catalogCardControl(listing, {
      key,
      size,
      // A held listing's own mint: its card buys and opens through it.
      mint: listing.mintId || "",
      freeNoSale,
      channelAccess,
      finalityPending: finalityWatch.pendingReadyAt(key) !== null,
      access: otherChain ? "available" : accessWatch.state(key),
      noHolder: !otherChain && accessWatch.listing(key)?.noReachableHolder === true,
      readability: marketAssetReadability.get(key),
      hasItem: marketAssetItems.has(key),
      downloading: pendingMarketDownloads.has(key),
      listingLoading: catalogListingLoading.has(`${listing.ledger}|${listing.tokenId}`),
    });
  }

  // Which waiting items -- for finality, and for an access answer -- are on
  // screen now. A hidden shelf shows none. An access read is for a card in
  // (or near) the viewport; where the browser cannot tell, every rendered
  // card counts.
  function syncFinalityWatch() {
    const hidden = els.storeSections.classList.contains("hidden");
    const nodes = (selector) => (hidden ? [] : [...els.storeSections.querySelectorAll(selector)]);
    finalityWatch.show(nodes("[data-finality-key]").map((node) => node.dataset.finalityKey));
    const accessNodes = nodes("[data-access-key]");
    if (!accessViewport) {
      accessWatch.show(accessNodes.map((node) => node.dataset.accessKey));
      return;
    }
    accessViewport.disconnect();
    accessOnScreen.clear();
    for (const node of accessNodes) {
      accessViewport.observe(node);
    }
  }

  // The access-waiting cards the viewport shows now, kept by the observer.
  function syncAccessViewport(entries) {
    for (const entry of entries) {
      const key = entry.target.dataset.accessKey;
      if (entry.isIntersecting) {
        accessOnScreen.add(key);
      } else {
        accessOnScreen.delete(key);
      }
    }
    accessWatch.show([...accessOnScreen]);
  }

  // Runtime answered that this Home cannot reach the item's pool
  // (`custody_elsewhere`): the listing on screen says so from now on, and so
  // does its card, as a listing read stating `custody_route: "unresolved"`.
  function markListingCustodyUnresolved(listing) {
    listing.custodyRoute = "unresolved";
    // `cardAccessState` reads the listing's own words; one built from an
    // item alone says only this.
    listing.accessState = listing.accessState || "available";
    if (currentOfferListing && marketItemKey(currentOfferListing.item) === marketItemKey(listing.item)) {
      currentOfferListing.custodyRoute = "unresolved";
    }
    accessWatch.note(catalogLedgerKey(listing.item), listing);
  }

  // One card's access read, for the watch: the item's own listing object,
  // which also teaches the card its readability. Not final yet hands the item
  // to the finality watch; every other answer is read by `listingReadOutcome`.
  async function readCatalogAccess(key) {
    const [ledger, tokenId] = key.split("|");
    try {
      const result = await readMarketListing({ item: { ledger, token_id: tokenId } }, undefined, true);
      if (result.legacy) {
        return listingReadOutcome({ legacy: true });
      }
      noteMarketListingReadability(result.listing, { access: false });
      return listingReadOutcome({ listing: result.listing });
    } catch (error) {
      if (error && error.code === PENDING_FINALITY_CODE && Number.isSafeInteger(error.readyAt)) {
        if (!finalityWatch.gaveUp(key)) {
          finalityWatch.markPending(key, error.readyAt);
        }
        return { kind: "pending" };
      }
      return listingReadOutcome({ code: error && error.code });
    }
  }

  // Checks that answer close together repaint the shelf once.
  function repaintAfterFinalityCheck() {
    if (finalityRepaintQueued) {
      return;
    }
    finalityRepaintQueued = true;
    window.setTimeout(() => {
      finalityRepaintQueued = false;
      renderSections();
    }, 0);
  }

  // The "about N min" on every waiting card, redrawn in place.
  function refreshFinalityCopy() {
    for (const node of els.storeSections.querySelectorAll("[data-finality-ready-at]")) {
      node.textContent = finalityCopy(Number(node.dataset.finalityReadyAt), Date.now());
    }
  }

  // One re-read of a waiting item's listing, for the watch. A listing that
  // loads ends the wait and teaches the card what the read learned.
  async function checkCatalogFinality(key) {
    const [ledger, tokenId] = key.split("|");
    try {
      const result = await readMarketListing({ item: { ledger, token_id: tokenId } }, undefined, true);
      if (result.legacy) {
        return { kind: "done" };
      }
      noteMarketListingReadability(result.listing);
      return { kind: "ready" };
    } catch (error) {
      return finalityCheckResult(error);
    }
  }

  // A press Runtime answered `pending_finality`: the card waits, and the
  // person reads why in the same words the card now shows.
  function notePendingFinality(ledger, tokenId, error) {
    if (!error || error.code !== PENDING_FINALITY_CODE) {
      return false;
    }
    finalityWatch.markPending(catalogLedgerKey({ ledger, tokenId }), error.readyAt);
    renderSections();
    showToast(error.message);
    return true;
  }

  // `<ledger>|<token_id>`, lowercase, the same identity for a catalog row and
  // for the `item` of a `ListingObject` this page fetched for it -- the only
  // two shapes this key is ever built from.
  function catalogLedgerKey(item) {
    const ledger = String((item && (item.ledger ?? "")) || "").toLowerCase();
    const tokenId = String((item && (item.tokenId ?? item.token_id ?? "")) || "").toLowerCase();
    return `${ledger}|${tokenId}`;
  }

  // What the row says while a purchase settles. Each stage is a different fact
  // about who is waiting for what, and none of them is a failure.
  function buyStateLabel(buyState) {
    const labels = {
      allowance_approval: say("marketplace.allowing_payment"),
      purchase_approval: say("marketplace.approving"),
      chain_settlement: say("marketplace.confirming"),
      access_evidence: say("marketplace.almost_yours"),
      declined: say("marketplace.declined"),
    };
    return labels[buyState.stage] || say("marketplace.buying");
  }

  function buyStateNote(buyState) {
    if (buyState.kind === "declined") {
      return DECLINED_COPY;
    }
    if (buyState.awaitsPerson) {
      return buyState.connectorId
        ? say("marketplace.approve_this_purchase_in_connector_id", { connectorId: buyState.connectorId })
        : say("marketplace.approve_this_purchase_in_your_wallet");
    }
    if (buyState.stage === "external_wallet_result") {
      return NOBODY_KNOWS;
    }
    if (buyState.stage === "chain_settlement") {
      return say("marketplace.your_purchase_is_being_confirmed");
    }
    if (buyState.stage === "access_evidence") {
      return say("marketplace.confirming_the_copy_is_yours");
    }
    return "";
  }

  function availabilitySummary(availability, { detailed = false } = {}) {
    if (availability.kind === "verified_fetch") {
      return say("marketplace.manifest_checked");
    }
    if (!detailed) {
      return say("marketplace.hosting_pool_availability_checked");
    }
    return say("marketplace.observed_replicas_required_replicas_custody", { observedReplicas: availability.observedReplicas, requiredReplicas: availability.requiredReplicas });
  }

  function accessStateLabel(accessState) {
    if (accessState === "creator") {
      return say("marketplace.you_listed_this");
    }
    if (accessState === "purchased") {
      return say("marketplace.owned");
    }
    return say("marketplace.available");
  }

  function abbreviateAddress(value) {
    if (value.length <= 14) {
      return value;
    }
    return `${value.slice(0, 8)}...${value.slice(-6)}`;
  }

  function foundButton(app, className) {
    const action = foundAction(app);
    if (!action) return "";
    const busy = state.foundBusy === app.id;
    // A paid app shows its price first. Whoever updates it has the pass.
    if (className === "store-pill" && app.paid && action === say("marketplace.install") && !busy) {
      return `<button class="${className}" type="button" data-action="found-detail" data-app="${escapeAttr(app.id)}">${say("marketplace.view")}</button>`;
    }
    return `<button class="${className}" type="button" data-action="install-found" data-app="${escapeAttr(app.id)}"${state.foundBusy ? " disabled" : ""}>${busy ? say("marketplace.installing") : action}</button>`;
  }

  function renderFoundRow(app) {
    return `
      <article class="store-row" data-action="found-detail" data-app="${escapeAttr(app.id)}" tabindex="0" aria-label="${escapeAttr(app.name)}" aria-description="${say("marketplace.enter_shows_more")}">
        ${appIconHtml(FOUND_ICON, "store-row-icon")}
        <div class="store-row-text">
          <div class="store-row-title">${escapeHtml(app.name)}</div>
          <div class="store-row-sub">${app.service ? `${say("marketplace.service_for_apps")} ` : app.webspace ? `${say("marketplace.webspace")} ` : ""}${escapeHtml(app.unavailable || app.description)}</div>
        </div>
        ${foundButton(app, "store-pill")}
      </article>
    `;
  }

  // Everything a person needs before Install: who published it, whether they
  // approved that publisher, and what the app asks for.
  function showFoundDetail(appId) {
    const app = foundApp(appId);
    if (!app) return;
    // An old refusal is not what a person opens this for.
    if (isOver(state.passPresses.get(app.id)?.answer)) state.passPresses.delete(app.id);
    const showPrice = app.paid && !app.unavailable;
    const price = showPrice ? passSection(appId) : "";
    renderDetail({
      icon: appIconHtml(FOUND_ICON, "modal-icon-size"), title: app.name, version: app.version, badges: "",
      isolateTitle: true,
      developer: say("marketplace.publisher_key_fingerprint", { fingerprint: app.fingerprint }), developerTitle: app.publisher,
      footerNote: app.trusted ? say("marketplace.you_approved_this_publisher") : say("marketplace.new_publisher"),
      body: `${aboutSection(app.description)}
        ${showPrice ? `<div id="found-pass" aria-live="polite">${price}</div>
        ${requestSection(say("marketplace.what_you_get"), whatYouGet({ ...app, numbered: hasCopies(app) }))}` : ""}
        ${requestSection(app.service ? say("marketplace.what_it_does_and_what_it_can_reach") : app.webspace ? say("marketplace.what_is_in_it_and_who_may_come") : say("marketplace.what_it_asks_for"), app.asks)}
        ${app.needs?.length ? requestSection(say("marketplace.services_it_uses"), app.needs.map(neededService)) : ""}
        ${app.incompatible ? requestSection(say("marketplace.status"), [app.incompatible]) : app.service ? requestSection(say("marketplace.before_it_runs"), [say("marketplace.home_asks_you_in_inbox_if_you_want_to_use_it")]) : ""}
        ${app.trusted ? "" : requestSection(say("marketplace.before_it_installs"), [say("marketplace.home_asks_you_to_approve_this_publisher_check")])}`,
      actions: foundButton(app, `modal-btn ${app.paid ? "secondary" : "primary"}`),
    });
    activateDetail();
    shownFound = app.id;
    shownFoundState = foundStands(app);
    if (showPrice) {
      shownPrice = price;
      lookAtPass(app);
    }
  }

  // While they are switched off, such an app is like any other whose pass this Home cannot check.
  function hasCopies(app) {
    return state.ownedCopies && app?.numbered;
  }

  function passSection(id) {
    const view = passView({ pass: state.passes.get(id), press: state.passPresses.get(id), numbered: hasCopies(foundApp(id) || {}) });
    const button = (action, label, more = "") => `<button class="modal-btn primary" type="button" data-action="${action}" data-app="${escapeAttr(id)}"${more}>${label}</button>`;
    const rows = view.offers.map(({ price, seller }, index) => `
      <li class="offer-row">
        <div class="offer-row-text"><div class="offer-row-price">${escapeHtml(price)}</div><div class="offer-row-meta">${escapeHtml(seller)}</div></div>
        <div class="offer-row-action">${button("buy-pass", say("marketplace.buy"), ` data-offer="${index}" aria-label="${escapeAttr(say("marketplace.buy_for_price", { price }))}"`)}</div>
      </li>`).join("");
    const next = { wallet: button("open-wallet", say("marketplace.open_wallet")), continue: button("buy-pass", say("marketplace.continue")),
      look: button("look-at-pass", say("marketplace.look_again")),
      switch: button("turn-on-paid-apps", say("marketplace.turn_on_paid_apps")),
      wait: `<button class="modal-btn secondary" type="button" aria-disabled="true" aria-busy="true">${say("marketplace.buying_2")}</button>` }[view.button];
    return `<section class="modal-section">
      <div class="modal-section-title">${say("marketplace.price")}</div>
      ${rows ? `<ul class="offer-list">${rows}</ul>` : ""}
      ${view.text ? `<div class="modal-description">${escapeHtml(view.text)}</div>` : ""}
      ${next ? `<div class="offer-row-action found-pass-action">${next}</div>` : ""}
    </section>`;
  }

  // Only the price changes under an open sheet, and only when it says something
  // else. The control that had the focus keeps it.
  function paintPass(appId) {
    const box = els.detailContent.querySelector("#found-pass");
    if (shownFound !== appId || !box) return;
    const price = passSection(appId);
    if (price !== shownPrice) {
      shownPrice = price;
      const focused = box.contains(document.activeElement);
      box.innerHTML = price;
      bindAppActions(box);
      if (focused) (box.querySelector("button") || els.detailContent.querySelector("[data-action='close-detail']")).focus();
    }
    checkShownFound();
  }

  function pressBuyPass(appId, index) {
    const pass = state.passes.get(appId);
    const offer = pass?.state === "buying" ? pass.offer : pass?.offers?.[Number(index)];
    if (offer) buyFoundPass(appId, offer);
  }

  function neededService(need) {
    const offered = state.foundApps.some((app) => app.service === need.service);
    const how = need.incompatible ? need.incompatible : need.here ? say("marketplace.it_is_on_this_home")
      : offered ? say("marketplace.home_gets_it_with_this_app_and_asks_you_in")
        : say("marketplace.nobody_offers_it_now_so_this_app_cannot_be");
    return say("marketplace.word_from_the_publisher_with_the_key_key_how", { word: need.word, key: need.key, how });
  }

  // The services of other publishers on this Home. They have no window, so this
  // is where their owner sees them.
  function servicesSection() {
    const shown = state.services.filter((service) => !state.search
      || `${service.word} ${service.about}`.toLowerCase().includes(state.search));
    if (!shown.length) return "";
    return `
      <section class="store-section" id="services-here">
        <div class="store-section-head"><h2 class="store-section-title">${say("marketplace.services_for_your_apps")}</h2></div>
        <div class="store-row-grid">${shown.map((service) => `
          <article class="store-row" data-action="service-detail" data-service="${escapeAttr(service.id)}" tabindex="0">
            ${appIconHtml(FOUND_ICON, "store-row-icon")}
            <div class="store-row-text">
              <div class="store-row-title">${escapeHtml(service.word)}</div>
              <div class="store-row-sub">${escapeHtml(service.state)}</div>
            </div>
          </article>`).join("")}</div>
      </section>`;
  }

  function showServiceDetail(name) {
    const service = state.services.find((candidate) => candidate.id === name);
    if (!service) return;
    shownService = service;
    const apps = service.usedBy.map((app) => app.app_name);
    renderDetail({
      icon: appIconHtml(FOUND_ICON, "modal-icon-size"), title: service.word, version: service.version, badges: "",
      isolateTitle: true,
      developer: say("marketplace.publisher_key_fingerprint", { fingerprint: service.fingerprint }), developerTitle: service.publisher,
      body: `${aboutSection(service.about)}
        ${requestSection(say("marketplace.status"), [service.state, say("marketplace.its_files_take_saved_bytes", { savedBytes: formatBytes(service.savedBytes) })])}
        ${requestSection(say("marketplace.what_it_does_and_what_it_can_reach"), service.words)}
        ${requestSection(say("marketplace.apps_that_use_it"), apps.length ? apps : [say("marketplace.no_app_uses_it")])}
        ${apps.length ? requestSection(say("marketplace.if_you_remove_it"), [say("marketplace.these_apps_are_removed_with_it_apps_their", { apps: apps.join(", ") })]) : ""}`,
      actions: `<button class="modal-btn secondary" type="button" data-action="remove-service-files">${say("marketplace.remove_it_and_its_files")}</button>
        <button class="modal-btn secondary" type="button" data-action="remove-service">${say("marketplace.remove")}</button>`,
    });
    rememberShown(service.word, () => state.services.find((candidate) => candidate.id === name), () => showServiceDetail(name));
    activateDetail();
  }

  // The WebSpaces of other people on this Home. Library shows what is in them.
  function webspacesSection() {
    const shown = state.webspaces.filter((space) => !state.search
      || `${space.id} ${space.title} ${space.about}`.toLowerCase().includes(state.search));
    if (!shown.length) return "";
    return `
      <section class="store-section" id="webspaces-here">
        <div class="store-section-head"><h2 class="store-section-title">${say("marketplace.webspaces_of_other_people")}</h2></div>
        <div class="store-row-grid">${shown.map((space) => `
          <article class="store-row" data-action="webspace-detail" data-webspace="${escapeAttr(space.id)}" tabindex="0">
            ${appIconHtml(FOUND_ICON, "store-row-icon")}
            <div class="store-row-text">
              <div class="store-row-title">${escapeHtml(space.title)}</div>
              <div class="store-row-sub">${escapeHtml(space.state)}</div>
            </div>
          </article>`).join("")}</div>
      </section>`;
  }

  function showWebspaceDetail(name) {
    const space = state.webspaces.find((candidate) => candidate.id === name);
    if (!space) return;
    shownWebspace = space;
    renderDetail({
      icon: appIconHtml(FOUND_ICON, "modal-icon-size"), title: space.title, version: space.version, badges: "",
      isolateTitle: true,
      developer: say("marketplace.publisher_key_fingerprint", { fingerprint: space.fingerprint }), developerTitle: space.publisher,
      body: `${aboutSection(space.about)}
        ${requestSection(say("marketplace.status"), [space.state])}
        ${requestSection(say("marketplace.what_is_in_it_and_who_may_come"), space.words)}`,
      actions: `<button class="modal-btn secondary" type="button" data-action="remove-webspace">${say("marketplace.end_its_stay")}</button>`,
    });
    activateDetail();
  }

  function actionButton(app) {
    if (!app.launchable) {
      return "";
    }
    return `<button class="store-pill" type="button" data-action="open" data-app="${escapeAttr(app.id)}" aria-label="${say("marketplace.open_name", { name: escapeAttr(app.name) })}">${say("marketplace.open")}</button>`;
  }

  function appIconHtml(app, extraClass = "") {
    const glyph = icons[app.icon] || icons.package;
    if (!app.iconRoute) {
      return `<span class="app-icon ${escapeAttr(app.gradient)} ${escapeAttr(extraClass)}">${glyph}</span>`;
    }
    return `<span class="app-icon app-icon-raster ${escapeAttr(extraClass)}"><img class="app-icon-img" src="${escapeAttr(app.iconRoute)}" alt="" draggable="false"><span class="app-icon-glyph" hidden>${glyph}</span></span>`;
  }

  function badgesHtml(app) {
    return app.badges.map((badge) => {
      const tip = badgeTooltip(badge);
      return `<span class="badge ${escapeAttr(badge)}"${tip ? ` title="${escapeAttr(tip)}"` : ""}>${escapeHtml(badgeLabel(badge))}</span>`;
    }).join("");
  }

  function badgeTooltip(badge) {
    const tips = {
      wallet: say("marketplace.supports_payments"),
      ddrm: say("marketplace.uses_protected_content"),
      installed: say("marketplace.installed_on_this_home"),
    };
    return tips[badge] || "";
  }

  // One dialog shows them all. What belonged to its last content goes with it, so
  // a late answer about that can neither paint over nor close what is open now.
  function dropShownDetail() {
    detailModels?.destroy();
    detailModels = null;
    shownFound = "";
    shownRow = null;
    currentOfferListing = null;
    currentOfferSheetProperties = false;
  }

  function renderDetail({ icon, title, isolateTitle = false, developer, developerTitle = "", version = "", badges, body, footerNote = "", actions = "" }) {
    dropShownDetail();
    detailPreviousFocus = document.activeElement;
    els.detailContent.innerHTML = `
      <header class="modal-header">
        ${icon}
        <div class="modal-title-section">
          <div class="modal-title">${isolateTitle ? outsideNameHtml(title) : escapeHtml(title)}</div>
          ${developer ? `<div class="modal-developer"${developerTitle ? ` title="${escapeAttr(developerTitle)}"` : ""}>${escapeHtml(developer)}</div>` : ""}
          ${version ? `<div class="modal-version">${say("marketplace.version_version", { version: escapeHtml(version) })}</div>` : ""}
          <div class="modal-badges">${badges}</div>
        </div>
        <button class="modal-close" type="button" data-action="close-detail" aria-label="${say("marketplace.close")}">${icons.close}</button>
      </header>
      <div class="modal-body">${body}</div>
      <footer class="modal-footer">
        ${footerNote ? `<div class="modal-footer-price"><span class="trust-chip">${escapeHtml(footerNote)}</span></div>` : ""}
        <div class="modal-footer-actions">
          <button class="modal-btn secondary" type="button" data-action="close-detail">${say("marketplace.close")}</button>
          ${actions}
        </div>
      </footer>
    `;
    shownSheet = els.detailContent.firstElementChild;
    bindAppActions(els.detailContent);
  }

  function activateDetail() {
    if (redrawing) return;
    els.detailModal.classList.add("active");
    // Opens on Close, never on the forward action: a key still held from the
    // row must not launch the app.
    els.detailContent.querySelector("[data-action='close-detail']")?.focus();
  }

  // Every item uses one detail layout: About, Status, Works with (when it has
  // relationships), Available actions and Technical details, with its one
  // forward action next to Close.
  function showAppDetail(appId) {
    const app = state.apps.find((candidate) => candidate.id === appId);
    if (!app) {
      return;
    }
    currentOfferListing = null;
    currentOfferSheetProperties = false;
    shownInstallation = app.removable;
    const update = updateOf(app);
    renderDetail({
      icon: appIconHtml(app, "modal-icon-size"), title: app.name, isolateTitle: Boolean(app.removable),
      developer: detailPublisher(app),
      developerTitle: app.developer, version: app.version,
      badges: badgesHtml(app), footerNote: packageLabel(app),
      body: `${aboutSection(app.description)}
        ${app.makerNote ? requestSection(say("marketplace.its_maker"), [app.makerNote]) : ""}
        ${app.modelCid
          ? listSection(say("marketplace.status"), [], `data-model-management role="group" aria-label="${say("marketplace.model_status")}"`)
          : listSection(say("marketplace.status"), statusItems(app, update))}
        ${relationshipSection(app)}
        ${listSection(say("marketplace.available_actions"), availableActionItems(app, update))}
        ${technicalDetails(app)}`,
      actions: app.modelCid ? '<span class="model-actions" data-model-actions></span>'
        : `${app.removable
          ? `<button class="modal-btn secondary" type="button" data-action="remove-installed" data-app="${escapeAttr(app.id)}">${say("marketplace.remove")}</button>` : ""}
          ${app.removable && !app.publisherApproved && app.trustState !== "revoked"
          ? `<button class="modal-btn primary" type="button" data-action="ask-publisher">${say("marketplace.approve_publisher")}</button>` : ""}
          ${update ? foundButton(update, "modal-btn secondary") : ""}
          ${app.launchable
          ? `<button class="modal-btn primary" type="button" data-action="open" data-app="${escapeAttr(app.id)}">${say("marketplace.open")}</button>`
          : ""}`,
    });
    if (app.modelCid) {
      // Runtime owns the model's state: the shared controller fills Status and
      // puts Get, Retry, Stop or Open in Assistant next to Close.
      const itemMarker = document.createElement("span");
      itemMarker.className = "permission-icon";
      itemMarker.innerHTML = icons.check;
      detailModels = window.ElastosModelManagement.create({
        root: els.detailContent.querySelector("[data-model-management]"), capsule: "marketplace", token: homeToken,
        buttonClass: "modal-btn secondary", primaryButtonClass: "modal-btn primary", cid: app.modelCid, compact: true, itemMarker,
        onReadyOpen: openReadyModelInAssistant,
        actionsRoot: els.detailContent.querySelector("[data-model-actions]"),
        // The dialog holds the download announcement: it stays in the modal a
        // screen reader reads, and a model detail keeps the app detail's sections.
        announceRoot: els.detailModal,
      });
      detailModels.setVisible(true);
    } else {
      const find = () => {
        const now = state.apps.find((candidate) => candidate.id === appId);
        const newer = now && updateOf(now);
        return now && { ...now, update: newer?.id, busy: newer && state.foundBusy };
      };
      rememberShown(app.name, find, () => showAppDetail(appId));
    }
    activateDetail();
  }

  // A shared model shows where prompts go before it opens in Assistant.
  function showSharedModelDetail(offerId) {
    const model = state.sharedModels.find((candidate) => candidate.id === offerId);
    if (!model) {
      return;
    }
    const facts = [{ term: say("marketplace.model"), value: model.facts.requestedModel }, ...model.facts.detailRows];
    renderDetail({
      icon: appIconHtml(MODEL_ICON, "modal-icon-size"), title: model.title, developer: say("marketplace.shared_by_owner", { owner: model.owner }),
      badges: badgesHtml({ badges: ["model", "shared"] }),
      footerNote: say("marketplace.access_ends_value", { value: new Date(model.expiresAt * 1000).toLocaleString(elastosWords.locale()) }),
      body: `${aboutSection(say("marketplace.shared_with_this_home_by_owner", { owner: model.owner }))}
        ${listSection(say("marketplace.status"), facts.map((row) => `${row.term}: ${row.value}`))}
        ${listSection(say("marketplace.available_actions"), [say("marketplace.open_in_assistant")])}
        ${technicalSection([say("marketplace.shared"), say("marketplace.model"), say("marketplace.remote")], [say("marketplace.offer_id_id", { id: model.id })])}`,
      actions: `<button class="modal-btn primary" type="button" data-action="use-shared-model" data-offer="${escapeAttr(model.id)}">${say("marketplace.open_in_assistant")}</button>`,
    });
    activateDetail();
  }

  function aboutSection(description) {
    return `<section class="modal-section">
          <div class="modal-section-title">${say("marketplace.about")}</div>
          <div class="modal-description">${escapeHtml(description)}</div>
        </section>`;
  }

  // A check says something is so. A request that nobody answered yet gets a dot.
  function requestSection(title, items) {
    return listSection(title, items).replaceAll(icons.check, '<span class="permission-dot" aria-hidden="true">•</span>');
  }

  function listSection(title, items, listAttributes = "") {
    return `
      <section class="modal-section">
        <div class="modal-section-title">${escapeHtml(title)}</div>
        <ul class="permissions-list"${listAttributes ? ` ${listAttributes}` : ""}>
          ${items.map((item) => `<li><span class="permission-icon">${icons.check}</span><span>${escapeHtml(item)}</span></li>`).join("")}
        </ul>
      </section>
    `;
  }

  // What a purchase costs, who is selling it, and what happens next. The
  // wallet asks for a signature, not for a decision, and it arrives after the
  // availability re-check -- so a person who has not seen the terms by then
  // has already waited minutes to see them.
  function showBuyConfirmation(mintId) {
    const listing = state.mediaListings.find((entry) => entry.mintId === mintId);
    const pending = pendingMediaBuys.get(mintId);
    if (!listing || listing.accessState !== "available" || (pending && pending.kind !== "declined")) {
      return;
    }
    dropShownDetail();
    detailPreviousFocus = document.activeElement;
    const { displayName } = listing;
    // The price as the card says it, with the exact coin below. A coin this
    // Home does not know has no price in words, so its full amount stands there.
    const money = formatMoney(listing);
    const known = money.unit !== "units";
    const price = known ? `${money.value}${money.unit ? ` ${money.unit}` : ""}` : money.title;
    const row = (label, value, { className = "", title = "" } = {}) => `
            <div class="item-property${className}"><dt>${escapeHtml(label)}</dt><dd${title ? ` title="${escapeAttr(title)}"` : ""}>${escapeHtml(value)}</dd></div>`;
    const operative = listing.item?.operative;
    const operativeLine = operative && operative.toLowerCase() !== String(listing.sellerAddress || "").toLowerCase()
      ? row(say("marketplace.operative"), operative)
      : "";
    els.detailContent.innerHTML = `
      <header class="modal-header">
        <div class="modal-title-section">
          <div class="modal-title">${outsideNameHtml(displayName)}</div>
          <div class="modal-developer">${escapeHtml(mediaKindWord(listing.mimeType))}</div>
        </div>
        <button class="modal-close" type="button" data-action="close-detail" aria-label="${say("marketplace.close")}">${icons.close}</button>
      </header>
      <div class="modal-body">
        <section class="modal-section">
          <dl class="item-properties-list buy-terms">
            ${row(say("marketplace.price_once"), price, { className: " buy-price" })}
            ${known ? row(say("marketplace.exactly"), money.title) : ""}
            ${row(say("marketplace.sold_by"), abbreviateAddress(listing.sellerAddress), { title: listing.sellerAddress })}
            ${row(say("marketplace.copies"), say("marketplace.one_of_uint256decimal_still_listed", { uint256Decimal: uint256Decimal(listing.quantity) }))}
          </dl>
          <details class="buy-details">
            <summary>${say("marketplace.all_details")}</summary>
            <dl class="item-properties-list">
              ${row(say("marketplace.seller"), listing.sellerAddress)}
              ${row(say("marketplace.coin"), listing.payToken)}
              ${row(say("marketplace.amount"), say("marketplace.uint256decimal_base_units", { uint256Decimal: uint256Decimal(listing.price) }))}
              ${row(say("marketplace.type"), mediaSubtitle(listing))}
              ${row(say("marketplace.token_id"), String(listing.tokenId ?? ""))}
              ${operativeLine}
              ${row(say("marketplace.copies_kept"), availabilitySummary(listing.availability, { detailed: true }))}
            </dl>
          </details>
        </section>
        <section class="modal-section">
          <p class="store-inline-note">${say("marketplace.your_wallet_asks_you_to_approve_the_payment_2")}</p>
        </section>
      </div>
      <footer class="modal-footer">
        <div class="modal-footer-price"></div>
        <div class="modal-footer-actions">
          <button class="modal-btn secondary" type="button" data-action="close-detail">${say("marketplace.cancel")}</button>
          <button class="modal-btn primary" type="button" data-action="confirm-buy" data-mint="${escapeAttr(listing.mintId)}">${escapeHtml(known ? say("marketplace.buy_for_price", { price }) : say("marketplace.buy"))}</button>
        </div>
      </footer>
    `;
    bindAppActions(els.detailContent);
    els.detailModal.classList.add("active");
    // Opens on Cancel, never on Buy: an Enter (or a held key's repeat) from
    // the card's own Buy must not confirm a spend.
    els.detailContent.querySelector(".modal-footer [data-action='close-detail']")?.focus();
  }

  // The link a listing lives at, for the person who listed it to pass on.
  // Runtime has answered with it since listings existed and no surface has ever
  // shown it, so the only way anyone could reach an item on another Home was to
  // already know its address.
  //
  // The link is handed over selected rather than copied for them. Reading a
  // capsule's clipboard authority is a boundary this app does not cross, and
  // its own gate holds that line, so the honest control is the text itself,
  // ready for the copy key.
  function showShareListing(mintId) {
    const listing = state.mediaListings.find((entry) => entry.mintId === mintId);
    if (!listing || listing.accessState !== "creator") {
      return;
    }
    dropShownDetail();
    // Share replaces the card menu. A single Escape returns to the card.
    detailPreviousFocus = cardMenuTrigger(mintId) || document.activeElement;
    closeCardMenus();
    els.detailContent.innerHTML = `
      <header class="modal-header">
        <div class="modal-title-section">
          <div class="modal-title">${say("marketplace.share_display_name", { displayName: escapeHtml(listing.displayName) })}</div>
          <div class="modal-developer">${say("marketplace.anyone_with_this_link_can_add_your_listing")}</div>
        </div>
        <button class="modal-close" type="button" data-action="close-detail" aria-label="${say("marketplace.close")}">${icons.close}</button>
      </header>
      <div class="modal-body">
        <section class="modal-section">
          <div class="modal-section-title">${say("marketplace.listing_link")}</div>
          <input id="share-listing-uri" class="store-import-input" type="text" readonly value="${escapeAttr(listing.listingUri)}">
          <p class="store-inline-note">${say("marketplace.the_link_is_selected_press_the_copy_key_then")}</p>
        </section>
      </div>
      <footer class="modal-footer">
        <div class="modal-footer-price"></div>
        <div class="modal-footer-actions">
          <button class="modal-btn primary" type="button" data-action="close-detail">${say("marketplace.close")}</button>
        </div>
      </footer>
    `;
    bindAppActions(els.detailContent);
    els.detailModal.classList.add("active");
    const field = els.detailContent.querySelector("#share-listing-uri");
    field?.focus();
    field?.select();
  }

  // --- Offer sheet: buy a market listing, from a link or from Explore ------
  //
  // One sheet, reusing `#detail-modal` / `.modal-overlay` exactly as every
  // other modal here does, for a `ListingObject` reached from either
  // starting point (task-9-brief, task-10-brief): a pasted link, or an
  // Explore card's own `(ledger, token_id)`. Readability is advisory
  // (shared-context.md D8) -- shown, never a gate.

  // `verified` needs no note, and `unknown` (R46) has nothing true to say
  // about where the item opens, so both say nothing; Buy stays enabled.
  function offerSheetReadabilityCopy(readability) {
    if (readability === "unverified") {
      return say("marketplace.not_yet_verified_to_open_here");
    }
    if (readability === "foreign") {
      return say("marketplace.opens_on_ela_city");
    }
    return "";
  }

  function offerSheetIcon(listing) {
    if (listing.asset.coverCid) {
      // `gradient-blue` under the cover: when the cover cannot be read, the
    // white glyph that replaces it needs a tile to stand on.
    return `<span class="app-icon app-icon-raster gradient-blue modal-icon-size"><img class="app-icon-img" data-content-cid="${escapeAttr(listing.asset.coverCid)}" alt="" draggable="false"><span class="app-icon-glyph" hidden>${icons.media}</span></span>`;
    }
    return `<span class="app-icon gradient-blue modal-icon-size" aria-hidden="true">${icons.media}</span>`;
  }

  // What the pasted link or the Explore item's `/listing` read answered.
  // `legacy: true` tells the caller to fall back to today's
  // `import_runtime_custody` path unchanged; otherwise a parsed listing, or
  // this throws.
  async function readMarketListing(start, actionId, cardAccess = false) {
    const answer = await requestMarketListing(start, actionId, cardAccess);
    if (answer && typeof answer === "object" && answer.legacy_listing === true) {
      return { legacy: true };
    }
    const parseCard = cardAccess && {
      [MARKET_CARD_ACCESS_SCHEMA_V1]: parseMarketCardAccess,
      [MARKET_CARD_NO_ACCESS_SCHEMA_V1]: parseMarketCardNoAccess,
    }[answer?.schema];
    const parsed = (parseCard || parseMarketListing)(answer);
    if (!parsed.ok) {
      throw Object.assign(new Error(say.english("marketplace.that_listing_could_not_be_read")), { code: "malformed" });
    }
    if (start.item && catalogLedgerKey(parsed.listing.item) !== catalogLedgerKey(start.item)) {
      throw Object.assign(new Error(marketListingErrorMessage("asset_mismatch")), { code: "asset_mismatch" });
    }
    return { legacy: false, listing: parsed.listing };
  }

  async function requestMarketListing(start, actionId, cardAccess = false) {
    const response = await fetch("/api/apps/marketplace/listing", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json",
        "x-elastos-home-token": homeToken,
        ...(actionId ? { "x-elastos-action-id": actionId } : {}),
      },
      body: JSON.stringify(cardAccess ? { start, card_access: true, without_offers: true } : { start }),
      signal: AbortSignal.timeout(35000),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) {
      const code = data && typeof data === "object" ? String(data.code || "") : "";
      // Not final yet: said with its estimate, and carried so a card can
      // wait for it. Any other shape under that code is not that answer.
      const readyAt = pendingFinalityFromAnswer(data);
      if (readyAt !== null) {
        throw Object.assign(new Error(finalityCopy(readyAt, Date.now())), { code, readyAt });
      }
      const errorCode = code === PENDING_FINALITY_CODE ? "malformed" : code;
      throw Object.assign(new Error(marketListingErrorMessage(errorCode)), { code: errorCode });
    }
    return data;
  }

  function marketListingErrorMessage(code) {
    const typed = runtimeListingStateCopy(code);
    if (typed) {
      return typed;
    }
    if (code === "asset_mismatch") {
      return say("marketplace.that_link_doesnt_match_this_item");
    }
    if (code === "unbound") {
      return say("marketplace.this_isnt_an_item_this_market_can_sell");
    }
    if (code === "not_a_listing") {
      return say("marketplace.that_link_isnt_a_listing");
    }
    if (code === "unavailable") {
      return MARKET_UNREACHABLE_COPY;
    }
    return say("marketplace.this_listing_could_not_be_opened_right_now");
  }

  // What this page actually learned the last time it read a `ListingObject`
  // for this item -- never a guess from the catalog index, and never a
  // purchase gate (D8). Feeds the Explore card's Open label once a market
  // purchase completes. `unknown` (R46) means Runtime could not learn it this
  // time, so the row goes back to "not learned yet" rather than keeping an
  // older answer or reading `unknown` as one.
  //
  // Every listing read lands here, so a card and a sheet read the same answer
  // about access too (`access: false` only from the access watch's own read,
  // which records its answer itself).
  function noteMarketListingReadability(listing, { access = true } = {}) {
    const key = catalogLedgerKey(listing.item);
    if (listing.asset.readability === "unknown") {
      marketAssetReadability.delete(key);
    } else {
      marketAssetReadability.set(key, listing.asset.readability);
    }
    marketAssetItems.set(key, listing.item);
    if (access) {
      accessWatch.note(key, listing);
    }
  }

  function offerPurchaseKey(listing) {
    return JSON.stringify([marketItemKey(listing.item), listing.item.kid, listing.asset.uri, listing.accessSubject]);
  }

  function openOfferSheet(listing, { properties = false, returnFocus = null } = {}) {
    // A named purchase can outlive every live offer. Keep Continue for
    // this buyer and asset. A hold with no seller ends on a fresh read.
    detailModels?.destroy();
    detailModels = null;
    shownFound = "";
    const key = offerPurchaseKey(listing);
    const recorded = recordedOfferAttempts.get(key);
    if (recorded && (!recorded.offer || offerSheetOwnershipCopy(listing.accessState))) {
      recordedOfferAttempts.delete(key);
    }
    // A new account or a different asset on this row stops the old poll.
    // Returning to the original listing offers an explicit status check.
    for (const [other, pending] of pendingOfferBuys) {
      const item = pending.body.item;
      if (!pending.paused && other !== key && item.chain_namespace === listing.item.chainNamespace
          && (pending.subject !== listing.accessSubject || marketItemKey(item) === marketItemKey(listing.item))) {
        pendingOfferBuys.set(other, { ...pending, paused: true });
      }
    }
    detailPreviousFocus = returnFocus || document.activeElement;
    currentOfferListing = listing;
    currentOfferSheetProperties = properties;
    renderOfferSheetContent(listing, {});
    els.detailModal.classList.add("active");
    // The sheet opens on its own Close, never on a Buy: the first key a
    // person presses must not be the one that spends money.
    els.detailContent.querySelector("[data-action='close-detail']")?.focus();
  }

  // The poll state for this item's offer, if a buy is running: read at every
  // paint, so a sheet that is opened again shows the right row as busy.
  function offerBuyStateFor(listing, seller) {
    const pending = pendingOfferBuys.get(offerPurchaseKey(listing));
    return pending && pending.seller === seller ? pending : null;
  }

  // Which purchase of this item is already under way, if any: one this page
  // is driving, or one Runtime answered `attempt_in_progress` for. Only one
  // purchase of an item runs at a time, so every other seller's Buy waits.
  // `{seller, recorded}`: `seller` is `null` when Runtime named none, and
  // `recorded` is the offer Runtime recorded (what Continue sends).
  function offerItemPurchaseInProgress(listing) {
    const key = offerPurchaseKey(listing);
    const pending = pendingOfferBuys.get(key);
    if (pending) {
      return { seller: pending.seller, recorded: pending.offer || null };
    }
    const recorded = recordedOfferAttempts.get(key);
    if (recorded) {
      return { seller: recorded.offer ? recorded.offer.seller : null, recorded: recorded.offer };
    }
    return null;
  }

  // True only while the sheet on screen is showing this exact item. A
  // background buy's poll tick must never repaint the modal once the person
  // has closed it or moved on to another item's sheet -- gated here instead
  // of trusting whichever `listing` object a loop closed over.
  function offerSheetShowingItem(item) {
    return Boolean(currentOfferListing)
      && els.detailModal.classList.contains("active")
      && marketItemKey(currentOfferListing.item) === marketItemKey(item);
  }

  // Repaints the sheet only if it is still open on this item, and always
  // from `currentOfferListing` -- the listing actually on screen -- rather
  // than a `listing` reference a background loop may be holding onto from
  // before the sheet was closed and reopened.
  function renderOfferSheetIfShowing(item, options = {}) {
    if (offerSheetShowingItem(item)) {
      renderOfferSheetContent(currentOfferListing, options);
    }
  }

  const OFFER_IN_PROGRESS_COPY = say("marketplace.another_purchase_of_this_item_is_in_progress");
  const LOST = `${say("marketplace.homes_answer_did_not_arrive")} `;
  const LOST_OFFER_COPY = say("marketplace.lost_if_you_said_no_in_your_wallet_check", { lost: LOST });
  // Runtime could not reach the market or the chain: nothing was bought and
  // pressing again is the whole remedy (R48). Said the same way for a
  // listing read and for a Buy.
  const MARKET_UNREACHABLE_COPY = say("marketplace.the_market_couldnt_be_reached_try_again");

  // What the sheet says instead of offering to buy something this Home
  // already holds or listed: `access_state` is Runtime's answer, and a Buy
  // on either would only be refused.
  function offerSheetOwnershipCopy(accessState) {
    if (accessState === "purchased") {
      return say("marketplace.you_own_this");
    }
    if (accessState === "creator") {
      return say("marketplace.you_listed_this");
    }
    return "";
  }

  function renderOfferSheetContent(listing, options = {}) {
    const focusMark = offerSheetFocusMark();
    currentOfferListing = listing;
    const changedFor = options.termsChangedFor || "";
    const changedOffer = changedFor ? listing.offers.find((entry) => entry.seller === changedFor) : null;
    // An item this Home bought shows what it is, not who else sells it:
    // offers are for a person who does not own it yet. Details asks for the
    // same view on any card.
    const properties = currentOfferSheetProperties || listing.accessState === "purchased";
    // The properties say where the item opens, so the header does not.
    const readabilityCopy = properties ? "" : offerSheetReadabilityCopy(listing.asset.readability);
    const ownership = offerSheetOwnershipCopy(listing.accessState);
    const inProgress = ownership ? null : offerItemPurchaseInProgress(listing);
    // A purchase Runtime recorded keeps its row even when its seller no
    // longer lists the item (R44): Continue on its recorded terms is the
    // only press that moves it on.
    const offers = offersWithRecordedAttempt(listing.offers, inProgress?.recorded);
    // This Home cannot reach the item's pool: nothing here can be bought,
    // downloaded or opened until the pool is added in Custody, and the sheet
    // says so instead of offering it.
    const elsewhere = listing.custodyRoute === "unresolved";
    const checkAccess = !elsewhere && !properties && !ownership && !inProgress
      && listing.accessUnknown && Boolean(listing.accessSubject);
    const download = !elsewhere && listing.accessState === "purchased" && listing.asset.readability !== "foreign";
    const downloadState = downloadControl(download && pendingMarketDownloads.has(catalogLedgerKey(listing.item)));
    const notes = [];
    if (elsewhere) {
      notes.push(CUSTODY_ELSEWHERE_COPY);
    }
    if (ownership) {
      notes.push(`${ownership}.`);
    } else if (checkAccess) {
      notes.push(say("marketplace.we_couldnt_check_whether_you_already_own_this"));
    }
    if (downloadState.status) {
      notes.push(downloadState.status);
    }
    const pending = pendingOfferBuys.get(offerPurchaseKey(listing));
    if (pending?.stage === "external_wallet_result") {
      notes.push(buyStateNote(pending));
    }
    if (pending?.lost) notes.push(LOST_OFFER_COPY);
    if (inProgress && !offers.some((entry) => entry.seller === inProgress.seller)) {
      notes.push(`${OFFER_IN_PROGRESS_COPY}.`);
    }
    if (changedOffer) {
      notes.push(changedOffer._gone
        ? say("marketplace.this_offer_is_no_longer_available")
        : say("marketplace.the_seller_changed_the_terms_review_and"));
    }
    els.detailContent.innerHTML = `
      <header class="modal-header">
        ${offerSheetIcon(listing)}
        <div class="modal-title-section">
          <div class="modal-title">${outsideNameHtml(listing.asset.title || say("marketplace.protected_item"))}</div>
          ${readabilityCopy ? `<div class="modal-developer">${escapeHtml(readabilityCopy)}</div>` : ""}
        </div>
        <button class="modal-close" type="button" data-action="close-detail" aria-label="${say("marketplace.close")}">${icons.close}</button>
      </header>
      <div class="modal-body">
        <div class="offer-sheet-status" role="status">${notes
          .map((note) => `<p class="store-inline-note offer-terms-note">${escapeHtml(note)}</p>`)
          .join("")}</div>
        ${properties ? itemPropertiesSection(listing) : `<section class="modal-section">
          <div class="modal-section-title">${say("marketplace.offers")}</div>
          <ul class="offer-list">
            ${offers.length
              ? offers.map((offer) => renderOfferRow(offer, {
                busy: offerBuyStateFor(listing, offer.seller),
                highlighted: offer.seller === changedFor && !offer._gone,
                readOnly: Boolean(ownership) || elsewhere || checkAccess,
                inProgress,
                buyerBalances: listing.buyerBalances,
              })).join("")
              : `<li class="offer-row offer-row-empty">${say("marketplace.no_live_offers")}</li>`}
          </ul>
          ${listing.offersTruncated
            ? `<p class="store-inline-note offer-truncated-note">${say("marketplace.showing_the_first_max_market_offers_sellers", { max_market_offers: MAX_MARKET_OFFERS })}</p>`
            : ""}
        </section>`}
      </div>
      <footer class="modal-footer">
        <div class="modal-footer-price"></div>
        <div class="modal-footer-actions">
          ${elsewhere
            ? `<button class="modal-btn primary" type="button" data-action="connect-default-pool" data-ledger="${escapeAttr(listing.item.ledger)}" data-token="${escapeAttr(listing.item.tokenId)}">${say("marketplace.connect_default_hosting_pool")}</button>`
            : ""}
          ${checkAccess
            ? `<button class="modal-btn primary" type="button" data-action="view-offers" data-ledger="${escapeAttr(listing.item.ledger)}" data-token="${escapeAttr(listing.item.tokenId)}">${say("marketplace.check_access")}</button>`
            : ""}
          ${download
            ? `<button class="modal-btn primary" type="button" data-action="download-market-copy"${downloadState.busy ? ' disabled aria-busy="true" aria-disabled="true"' : ""}>${escapeHtml(downloadState.label)}</button>`
            : ""}
          <button class="modal-btn secondary" type="button" data-action="close-detail">${say("marketplace.close")}</button>
        </div>
      </footer>
    `;
    bindAppActions(els.detailContent);
    restoreOfferSheetFocus(focusMark);
  }

  // Where a bought item opens, in plain words. `unknown` has nothing true to
  // say, so it says nothing.
  function itemPropertiesOpensCopy(readability) {
    if (readability === "foreign") {
      return say("marketplace.opens_on_ela_city");
    }
    if (readability === "verified" || readability === "unverified") {
      return say("marketplace.opens_here");
    }
    return "";
  }

  // What an item is, from its own `ListingObject`, plus who listed it when
  // this page's market row names them. Long values are shortened and keep
  // their full form in the title. Every value is escaped here, once.
  function itemPropertiesSection(listing) {
    const row = state.catalog.find((entry) => catalogLedgerKey(entry) === catalogLedgerKey(listing.item));
    const rows = [
      [say("marketplace.title"), listing.asset.title || (row && row.displayName) || say("marketplace.protected_item")],
      [say("marketplace.description"), listing.asset.description],
      [say("marketplace.listed_by"), row && row.sellerAddress, true],
      [say("marketplace.chain"), listing.item.network],
      [say("marketplace.ledger"), listing.item.ledger, true],
      [say("marketplace.token_id"), listing.item.tokenId, true],
      [say("marketplace.operative"), listing.item.operative, true],
      ["KID", listing.item.kid, true],
      [say("marketplace.media_type"), listing.asset.mimeType || listing.asset.category],
      [say("marketplace.opens"), itemPropertiesOpensCopy(listing.asset.readability)],
    ].filter(([, value]) => typeof value === "string" && value.length > 0);
    return `
        <section class="modal-section item-properties">
          <div class="modal-section-title">${say("marketplace.details")}</div>
          <dl class="item-properties-list">
            ${rows.map(([label, value, shorten]) => `
            <div class="item-property">
              <dt>${escapeHtml(label)}</dt>
              <dd${shorten ? ` class="mono" title="${escapeAttr(value)}"` : ""}>${escapeHtml(shorten ? abbreviateAddress(value) : value)}</dd>
            </div>`).join("")}
          </dl>
        </section>`;
  }

  // A repaint replaces every control in the sheet, and a poll repaints it
  // every few seconds. Which control had focus is remembered by what it is
  // -- the seller's row, or the action it takes -- so focus comes back to the
  // same control rather than falling to the page behind the sheet.
  function offerSheetFocusMark() {
    const active = document.activeElement;
    if (!active || !els.detailModal.classList.contains("active") || !els.detailContent.contains(active)) {
      return null;
    }
    return {
      seller: active.closest(".offer-row")?.dataset.seller || "",
      action: active.dataset.action || "",
    };
  }

  function restoreOfferSheetFocus(mark) {
    if (!mark) {
      return;
    }
    const byData = (selector, name, value) => [...els.detailContent.querySelectorAll(selector)]
      .find((node) => node.dataset[name] === value);
    const row = mark.seller ? byData(".offer-row", "seller", mark.seller) : null;
    const target = row?.querySelector("button:not([disabled])")
      || (mark.action ? byData("[data-action]", "action", mark.action) : null)
      || els.detailContent.querySelector("[data-action='close-detail']");
    target?.focus();
  }

  // One offer, as a row: who is selling, at what price and quantity, and
  // what pressing the row does next. `offer` is always the listing's own
  // live entry for this seller -- `applyTermsChanged` keeps it that way, so
  // this never renders (or lets Buy resubmit) terms Runtime already
  // rejected. An offer Runtime marked `_gone` (its `current` was `null`)
  // keeps its row, without a Buy control and without the terms it no longer
  // has, so a person can see what happened rather than watch it vanish.
  //
  // A control that cannot act right now is `aria-disabled`, not `disabled`:
  // it keeps focus through a repaint, and it carries no `data-action`, so
  // pressing it does nothing.
  function renderOfferRow(offer, { busy, highlighted, readOnly, inProgress, buyerBalances } = {}) {
    // A seller can change the pay token while a purchase settles. Use the
    // recorded terms for both the price and the balance on that row.
    const terms = inProgress?.recorded?.seller === offer.seller ? inProgress.recorded : offer;
    const money = formatMoney(terms);
    const sellerLabel = abbreviateAddress(offer.seller);
    const seller = escapeAttr(offer.seller);
    let meta = (highlighted ? say("marketplace.uint256decimal_available_new_terms", { uint256Decimal: escapeHtml(uint256Decimal(offer.quantity)) }) : say("marketplace.uint256decimal_available", { uint256Decimal: escapeHtml(uint256Decimal(offer.quantity)) }));
    let action = "";
    let rowClass = highlighted ? " offer-row-changed" : "";
    if (offer._gone) {
      meta = say("marketplace.this_offer_is_no_longer_available_2");
      rowClass = " offer-row-gone";
    } else if (readOnly) {
      action = "";
    } else if (busy && !busy.paused) {
      action = busy.awaitsPerson
        ? `<button class="modal-btn primary" type="button" data-action="open-wallet" data-seller="${seller}">${say("marketplace.approve_in_wallet")}</button>`
        : `<button class="modal-btn secondary" type="button" aria-disabled="true" aria-busy="true" data-seller="${seller}">${escapeHtml(buyStateLabel(busy))}</button>`;
    } else if (inProgress && inProgress.seller === offer.seller) {
      // The purchase Runtime recorded for this seller: Continue sends exactly
      // the recorded terms, which is what lets Runtime resume it.
      meta = say("marketplace.purchase_in_progress");
      rowClass = " offer-row-in-progress";
      const label = busy?.paused ? say("marketplace.check_status") : say("marketplace.continue");
      const accessibleLabel = label === say("marketplace.continue") ? say("marketplace.continue_the_purchase_from_seller", { seller: offer.seller }) : say("marketplace.check_status_of_the_purchase_from_seller", { seller: offer.seller });
      action = `<button class="modal-btn primary" type="button" data-action="buy-offer" data-seller="${seller}" aria-label="${escapeAttr(accessibleLabel)}">${label}</button>`;
      if (busy?.awaitsPerson) {
        action += `<button class="modal-btn secondary" type="button" data-action="open-wallet" data-seller="${seller}">${say("marketplace.approve_in_wallet")}</button>`;
      }
    } else if (inProgress) {
      meta = OFFER_IN_PROGRESS_COPY;
      action = `<button class="modal-btn secondary" type="button" aria-disabled="true" data-seller="${seller}" aria-label="${escapeAttr(say("marketplace.buy_from_seller_offer_in_progress_copy", { seller: offer.seller, offer_in_progress_copy: OFFER_IN_PROGRESS_COPY }))}">${say("marketplace.buy")}</button>`;
    } else {
      action = `<button class="modal-btn primary" type="button" data-action="buy-offer" data-seller="${seller}" aria-label="${escapeAttr(say("marketplace.buy_from_seller_for_title", { seller: offer.seller, title: money.title }))}" title="${escapeAttr(say("marketplace.buy_from_seller", { seller: offer.seller }))}">${say("marketplace.buy")}</button>`;
    }
    // Balance is informational. Runtime decides whether a new payment can start.
    const held = buyerBalances?.[terms.payToken];
    if (held && !offer._gone) {
      const balance = formatMoney({ price: held, payToken: terms.payToken });
      meta += ` ${say("marketplace.you_have_value_value2", { value: escapeHtml(balance.value), value2: balance.unit ? ` ${escapeHtml(balance.unit)}` : "" })}`;
    }
    if (busy?.feeReplacementEffectId && !readOnly && !offer._gone) {
      action += `<button class="modal-btn secondary" type="button" data-action="replace-buy-hash" data-seller="${seller}">${say("marketplace.replacement_hash")}</button>`;
    }
    const price = offer._gone
      ? ""
      : `${escapeHtml(money.value)}${money.unit ? ` <small>${escapeHtml(money.unit)}</small>` : ""}`;
    return `
      <li class="offer-row${rowClass}" data-seller="${seller}">
        <div class="offer-row-text">
          <div class="offer-row-seller" title="${seller}">${escapeHtml(sellerLabel)}</div>
          <div class="offer-row-meta">${meta}</div>
        </div>
        <div class="offer-row-price" title="${escapeAttr(offer._gone ? "" : money.title)}">${price}</div>
        ${action ? `<div class="offer-row-action">${action}</div>` : ""}
      </li>
    `;
  }

  // Replaces `seller`'s entry in `listing.offers` with the fresh terms
  // Runtime just re-read (or drops it, marked `_gone`, when `current` is
  // `null`), so the listing itself -- the one thing every render and every
  // future Buy reads from -- never again shows or resubmits terms Runtime
  // already refused.
  function applyTermsChanged(listing, seller, current) {
    const index = listing.offers.findIndex((entry) => entry.seller === seller);
    if (index === -1) {
      return;
    }
    listing.offers[index] = current === null ? { ...listing.offers[index], _gone: true } : current;
  }

  // `agreed.quantity` is always `"0x1"` in this slice (shared-context.md
  // §5.2) -- never the seller's own available quantity, which is what the
  // offer's `quantity` field actually names.
  function buyOfferRequestBody(listing, offer) {
    return {
      item: marketItemClaim(listing.item),
      asset_uri: listing.asset.uri,
      seller: offer.seller,
      agreed: { price: offer.price, pay_token: offer.payToken, quantity: "0x1" },
    };
  }

  function offerBareOutcomeMessage(kind, payToken) {
    if (kind === "own_offer") {
      return say("marketplace.you_cant_buy_your_own_offer");
    }
    if (kind === "already_owned") {
      return say("marketplace.you_already_own_this");
    }
    if (kind === "asset_mismatch") {
      return say("marketplace.this_listing_no_longer_matches_the_item");
    }
    return buyRefusalCopy({ code: kind }, payTokenSymbol(payToken)) || say("marketplace.the_purchase_did_not_finish");
  }

  // Mirrors `buyMedia`, with its progress in the sheet. Check status sends the
  // original request again after polling pauses, and `terms_changed` shows the
  // fresh terms and never retries. Every repaint goes through
  // `renderOfferSheetIfShowing`, so it never overwrites another item's sheet.
  async function buyOffer(listing, offer) {
    const key = offerPurchaseKey(listing);
    const pending = pendingOfferBuys.get(key);
    if (pending && !pending.paused) return;
    // One purchase of an item at a time: while one runs, or while Runtime
    // holds one recorded for another seller, only that seller's row acts.
    const inProgress = offerItemPurchaseInProgress(listing);
    if (inProgress && (inProgress.recorded === null || inProgress.seller !== offer.seller)) {
      return;
    }
    // A reopened sheet may have fresh terms. Keep the original request.
    const body = pending?.body || buyOfferRequestBody(listing, offer);
    const purchase = { seller: offer.seller, offer, body, subject: listing.accessSubject };
    let active = { ...purchase, kind: "wait", stage: "", awaitsPerson: false, connectorId: "" };
    pendingOfferBuys.set(key, active);
    renderOfferSheetIfShowing(listing.item);
    const deadline = Date.now() + BUY_POLL_BUDGET_MS;
    while (pendingOfferBuys.get(key) === active) {
      let answer;
      try {
        answer = await postObjectProvider("buy_offer", body);
      } catch (error) {
        answer = error.answer;
      }
      if (pendingOfferBuys.get(key) !== active) return;
      if (!answer) {
        // If that was the end, the same request buys anew: only a press sends it.
        pendingOfferBuys.set(key, { ...active, paused: true, lost: true });
        renderOfferSheetIfShowing(listing.item);
        showToast(LOST_OFFER_COPY, true);
        return;
      }
      const outcome = parseBuyOfferAnswer(answer);
      // A running purchase keeps its recorded terms: a Continue row added
      // for a seller that no longer lists the item must stay on the sheet
      // while that purchase settles, or its progress would have no row.
      if (outcome.kind !== "attempt_in_progress" && outcome.kind !== "wait") {
        recordedOfferAttempts.delete(key);
      }
      if (outcome.kind === "attempt_in_progress") {
        // Another purchase of this item is already under way on terms
        // Runtime recorded earlier. Nothing was started for this press; the
        // sheet now shows which seller that purchase is with, and holds
        // every other seller's Buy until it is done.
        pendingOfferBuys.delete(key);
        recordedOfferAttempts.set(key, { offer: outcome.current });
        renderOfferSheetIfShowing(listing.item);
        // The in-sheet note is rebuilt on every paint; the toast is the
        // persistent status region, so this is what gets announced.
        showToast(`${OFFER_IN_PROGRESS_COPY}.`, false);
        return;
      }
      if (outcome.kind === "complete") {
        pendingOfferBuys.delete(key);
        // What this listing said is now what the item's catalog row reads,
        // so a pending adoption's row can offer Download copy at once.
        noteMarketListingReadability(listing);
        if (outcome.adoption === "foreign") {
          marketAssetReadability.set(catalogLedgerKey(listing.item), "foreign");
        }
        if (outcome.adoption === "custody_elsewhere") {
          markListingCustodyUnresolved(listing);
        }
        showToast(offerCompletionMessage(outcome.adoption), false);
        if (offerSheetShowingItem(listing.item)) {
          closeDetail();
        }
        await Promise.all([loadMediaData(), state.catalogLoaded ? loadCatalogItems({ kept: true }) : Promise.resolve()]);
        render();
        return;
      }
      if (outcome.kind === "terms_changed") {
        pendingOfferBuys.delete(key);
        applyTermsChanged(listing, offer.seller, outcome.current);
        // A sheet that was opened again meanwhile has a listing of its own:
        // without the terms it would say "new terms" beside the old price.
        if (offerSheetShowingItem(listing.item) && currentOfferListing !== listing) {
          applyTermsChanged(currentOfferListing, offer.seller, outcome.current);
        }
        renderOfferSheetIfShowing(listing.item, { termsChangedFor: offer.seller });
        showToast(
          outcome.current === null
            ? say("marketplace.this_offer_is_no_longer_available")
            : say("marketplace.the_seller_changed_the_terms_review_and"),
          false,
        );
        return;
      }
      if (outcome.kind === "custody_elsewhere") {
        // Refused before payment: this Home cannot reach the item's pool. The
        // sheet and the card learn it from this answer, as they would from
        // a listing read, and stop offering Buy.
        pendingOfferBuys.delete(key);
        markListingCustodyUnresolved(listing);
        showToast(buyRefusalCopy({ code: outcome.kind }), true);
        renderOfferSheetIfShowing(listing.item);
        render();
        return;
      }
      if (outcome.kind === "wallet_default") {
        // Refused before any Wallet request: this Home has no usable Wallet
        // account for the chain (D5, STAB-24). The words say what to add.
        pendingOfferBuys.delete(key);
        showToast(buyRefusalCopy(answer), true);
        renderOfferSheetIfShowing(listing.item);
        return;
      }
      if (
        outcome.kind === "own_offer"
        || outcome.kind === "already_owned"
        || outcome.kind === "asset_mismatch"
        || outcome.kind === "transaction_reverted"
        || outcome.kind === "allowance_reverted"
        || outcome.kind === "transaction_cannot_land"
        || outcome.kind === "insufficient_balance"
        || outcome.kind === "insufficient_allowance"
        || outcome.kind === "insufficient_gas"
      ) {
        pendingOfferBuys.delete(key);
        showToast(offerBareOutcomeMessage(outcome.kind, offer.payToken), true);
        renderOfferSheetIfShowing(listing.item);
        return;
      }
      if (outcome.kind === "unavailable") {
        // Runtime could not reach the market or the chain (R48). Nothing
        // was bought; the same Buy tries again.
        pendingOfferBuys.delete(key);
        showToast(MARKET_UNREACHABLE_COPY, true);
        renderOfferSheetIfShowing(listing.item);
        return;
      }
      if (outcome.kind === "wait") {
        active = { ...purchase, ...outcome };
        if (active.stage === "external_wallet_result" || Date.now() > deadline) {
          pendingOfferBuys.set(key, { ...active, paused: true });
          renderOfferSheetIfShowing(listing.item);
          return;
        }
        pendingOfferBuys.set(key, active);
        renderOfferSheetIfShowing(listing.item);
        await pause(BUY_POLL_MS);
        continue;
      }
      // failed -- a real failed purchase, including a declined approval,
      // which is the person's own decision and nothing this loop retries on
      // their behalf.
      pendingOfferBuys.delete(key);
      showToast(
        outcome.stage === "declined"
          ? DECLINED_COPY
          : buyRefusalCopy(answer) || say("marketplace.the_purchase_did_not_finish"),
        true,
      );
      renderOfferSheetIfShowing(listing.item);
      return;
    }
  }

  // Explore's own way in: the chain's own key, never an account
  // (shared-context.md D14), reaching the same sheet a pasted link opens.
  async function buyCatalogItem(ledger, tokenId) {
    const key = `${ledger}|${tokenId}`;
    if (catalogListingLoading.has(key)) {
      return;
    }
    catalogListingLoading.add(key);
    markCatalogListingBusy(ledger, tokenId, true);
    try {
      const result = await readMarketListing({ item: { ledger, token_id: tokenId } });
      if (!result.legacy) {
        noteMarketListingReadability(result.listing);
      }
      // The person moved on while the listing was read -- another sheet or
      // detail is open now. This late answer must not replace it.
      if (els.detailModal.classList.contains("active")) {
        return;
      }
      if (result.legacy) {
        showToast(say("marketplace.that_item_could_not_be_loaded"), true);
        return;
      }
      openOfferSheet(result.listing);
    } catch (error) {
      if (!notePendingFinality(ledger, tokenId, error)) {
        showToast(publicError(error.message, say("marketplace.that_item_could_not_be_loaded")), true);
      }
    } finally {
      catalogListingLoading.delete(key);
      markCatalogListingBusy(ledger, tokenId, false);
    }
  }

  // View is the same sheet, for an item whose access the chain could not
  // settle: it shows the listing the card was read from, without reading it
  // again.
  function viewCatalogItem(ledger, tokenId) {
    const listing = accessWatch.listing(catalogLedgerKey({ ledger, tokenId }));
    if (listing) {
      openOfferSheet(listing);
    }
  }

  // Both Explore controls show when they are reading the listing. The flag is
  // set on whatever card controls are on screen now; `catalogActionButton`
  // reads `catalogListingLoading` so a repaint in between keeps it.
  function markCatalogListingBusy(ledger, tokenId, busy) {
    for (const node of document.querySelectorAll('[data-action="buy-listing"], [data-action="view-offers"]')) {
      if (node.dataset.ledger !== ledger || node.dataset.token !== tokenId) {
        continue;
      }
      if (busy) {
        node.setAttribute("aria-busy", "true");
        node.setAttribute("aria-disabled", "true");
      } else {
        node.removeAttribute("aria-busy");
        node.removeAttribute("aria-disabled");
      }
    }
  }

  // Details on a bought Explore card: the item's own `ListingObject`, read by
  // the chain's own key, shown as properties in the item sheet. What the read
  // learns about readability also updates the card behind the sheet.
  async function showCatalogDetails(ledger, tokenId) {
    const key = `${ledger}|${tokenId}`;
    if (catalogListingLoading.has(key)) {
      return;
    }
    catalogListingLoading.add(key);
    try {
      const result = await readMarketListing({ item: { ledger, token_id: tokenId } });
      if (result.legacy) {
        showToast(say("marketplace.that_item_could_not_be_loaded"), true);
        return;
      }
      noteMarketListingReadability(result.listing);
      // The card now shows what the read learned. The repaint replaces the
      // pressed control, so Close returns focus to its successor.
      renderSections();
      // The person moved on while the listing was read -- another sheet or
      // detail is open now. This late answer must not replace it.
      if (els.detailModal.classList.contains("active")) {
        return;
      }
      const successor = [...document.querySelectorAll('[data-action="item-details"]')]
        .find((node) => node.dataset.ledger === ledger && node.dataset.token === tokenId);
      openOfferSheet(result.listing, { properties: true, returnFocus: successor || null });
    } catch (error) {
      if (!notePendingFinality(ledger, tokenId, error)) {
        showToast(publicError(error.message, say("marketplace.that_item_could_not_be_loaded")), true);
      }
    } finally {
      catalogListingLoading.delete(key);
    }
  }

  // A `purchased`/`creator` catalog row whose
  // readability this page has not yet learned neither guesses "Open" nor
  // stays silent -- it reads the item's own `ListingObject` first, then
  // shows the label that answer actually earns.
  async function openCatalogPurchase(ledger, tokenId) {
    const key = `${ledger}|${tokenId}`;
    if (catalogListingLoading.has(key)) {
      return;
    }
    catalogListingLoading.add(key);
    try {
      const result = await readMarketListing({ item: { ledger, token_id: tokenId } });
      if (result.legacy) {
        return;
      }
      noteMarketListingReadability(result.listing);
      if (result.listing.asset.readability !== "foreign") {
        // Verified, unverified or unknown: this Home's own open path takes it from
        // here once adoption has written the mint (D10) -- reloading is
        // what lets that merge happen; nothing here invents a way to open it.
        await Promise.all([loadMediaData(), loadCatalogItems({ kept: true })]);
      }
      if (els.detailModal.classList.contains("active") && offerSheetShowingItem(result.listing.item)) {
        openOfferSheet(result.listing, { properties: currentOfferSheetProperties });
      }
      render();
    } catch (error) {
      if (!notePendingFinality(ledger, tokenId, error)) {
        showToast(publicError(error.message, say("marketplace.that_item_could_not_be_loaded")), true);
      }
    } finally {
      catalogListingLoading.delete(key);
    }
  }

  function closeDetail() {
    dropShownDetail();
    els.detailModal.classList.remove("active");
    const restore = detailPreviousFocus?.dataset?.action === "card-menu"
      ? cardMenuTrigger(detailPreviousFocus.dataset.mint) : detailPreviousFocus;
    detailPreviousFocus = null;
    if (restore && typeof restore.focus === "function" && document.contains(restore)) {
      restore.focus();
    }
  }

  function trapDetailFocus(event) {
    const focusables = [...els.detailContent.querySelectorAll(
      'button:not([disabled]), summary, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
    )].filter((node) => !node.closest("[hidden]") && node.offsetParent !== null && node.checkVisibility());
    if (focusables.length < 2) {
      event.preventDefault();
      focusables[0]?.focus();
      return;
    }
    const index = focusables.indexOf(document.activeElement);
    event.preventDefault();
    if (event.shiftKey) {
      focusables[index <= 0 ? focusables.length - 1 : index - 1].focus();
      return;
    }
    focusables[index >= focusables.length - 1 ? 0 : index + 1].focus();
  }

  function statusItems(app, update) {
    const items = [
      say("marketplace.trust_trust_label", { trustLabel: trustLabel(app.trustState) }),
      (app.installed ? say("marketplace.status_installed_on_this_home") : say("marketplace.status_not_installed_on_this_home")),
      app.walletConnector ? say("marketplace.use_open_through_wallet")
        : (app.launchable ? say("marketplace.launch_open_from_home_available") : say("marketplace.launch_open_from_home_unavailable")),
    ];
    if (update) {
      items.push(say("marketplace.version_version_is_available", { version: update.version }));
    }
    if (app.paymentState === "provider") {
      items.push(say("marketplace.supports_payments"));
    }
    if (app.drmState === "provider") {
      items.push(say("marketplace.uses_protected_content"));
    }
    return items;
  }

  function availableActionItems(app, update) {
    if (app.walletConnector) {
      return [say("marketplace.open_the_name_connection_window_through", { name: app.name })];
    }
    if (update) {
      return [...app.availableActions, say("marketplace.update")];
    }
    if (app.removable && app.trustState === "revoked") {
      return [say("marketplace.if_its_publisher_offers_another_version")];
    }
    if (app.availableActions.length) {
      return app.availableActions.map((action) => action);
    }
    return [say("marketplace.no_executable_actions_declared")];
  }

  function relationshipSection(app) {
    const items = [];
    if (app.viewerTitle) items.push(say("marketplace.opens_with_viewer_title", { viewerTitle: app.viewerTitle }));
    if (app.acceptedContent.length) items.push(say("marketplace.accepts_accepted_content", { acceptedContent: app.acceptedContent.join(", ") }));
    if (app.dependencies.length) items.push(say("marketplace.needs_dependencies", { dependencies: app.dependencies.join(", ") }));
    return items.length ? listSection(say("marketplace.works_with"), items) : "";
  }

  function technicalDetails(app) {
    return app.modelCid
      ? technicalSection([app.sourceSummary, roleLabel(app.role), say("marketplace.model")], [
        packageLabel(app), say("marketplace.publisher_developer", { developer: app.developer }), say("marketplace.content_id_model_cid", { modelCid: app.modelCid }), say("marketplace.content_bytes_bytes", { contentBytes: app.contentBytes.toLocaleString(elastosWords.locale()) }),
      ])
      : technicalSection([app.sourceSummary, roleLabel(app.role), app.capsuleType || say("marketplace.unknown")], [
        signatureLabel(app), packageLabel(app), ...(app.developer ? [say("marketplace.publisher_developer", { developer: app.developer })] : []),
      ]);
  }

  function technicalSection([source, role, type], rows) {
    return `
      <details class="modal-section technical-details">
        <summary class="modal-section-title">${say("marketplace.technical_details")}</summary>
        <div class="requirements-grid">
          <div class="requirement-item"><div class="requirement-value">${escapeHtml(source)}</div><div class="requirement-label">${say("marketplace.source")}</div></div>
          <div class="requirement-item"><div class="requirement-value">${escapeHtml(role)}</div><div class="requirement-label">${say("marketplace.role")}</div></div>
          <div class="requirement-item"><div class="requirement-value">${escapeHtml(type)}</div><div class="requirement-label">${say("marketplace.type")}</div></div>
        </div>
        <ul class="permissions-list">
          ${rows.map((row) => `<li><span class="permission-icon">${icons.check}</span><span>${escapeHtml(row)}</span></li>`).join("")}
        </ul>
      </details>
    `;
  }

  function packageLabel(app) {
    if (app.publisherKey) return say("marketplace.signed_by_its_publisher");
    if (app.modelCid) return say("marketplace.catalog_signature_verified");
    return app.developer ? say("marketplace.release_signature_verified") : say("marketplace.publisher_verification_unavailable");
  }

  function trustLabel(stateValue) {
    const labels = {
      "verified-at-install": say("marketplace.signature_checked_when_it_was_installed"),
      revoked: say("marketplace.withdrawn_by_its_publisher"),
      "cid-with-manifest-signature": say("marketplace.published_content_and_manifest_signature"),
      "local-manifest-signature": say("marketplace.local_manifest_signature_declared"),
      "cid-without-manifest-signature": say("marketplace.published_content_declared"),
      "local-dev": say("marketplace.local_app"),
    };
    return labels[stateValue] || say("marketplace.not_declared");
  }

  function signatureLabel(app) {
    const labels = {
      "verified-at-install": say("marketplace.signature_checked_when_it_was_installed"),
      "manifest-signature-declared": say("marketplace.manifest_signature_declared"),
      "no-manifest-signature": say("marketplace.manifest_signature_not_declared"),
    };
    return labels[app.signatureState] || say("marketplace.manifest_signature_status_unavailable");
  }

  function openApp(appId) {
    const app = state.apps.find((candidate) => candidate.id === appId);
    if (!app?.launchable || !app.launchTarget) {
      showToast(say("marketplace.this_app_cannot_open_now"), true);
      return;
    }
    if (window.top === window || !homeParentOrigin) {
      showToast(say("marketplace.open_marketplace_from_home_to_launch_apps"), true);
      return;
    }
    window.top.postMessage({
      type: "home:open-target",
      target: app.walletConnector ? "wallet" : app.launchTarget,
      ...(app.walletConnector ? { query: { connect: app.id } } : {}),
      homeToken,
    }, homeParentOrigin);
  }

  // Open a copy this Home now holds, in the viewer its kind needs: the kind
  // Runtime states for the copy it just built, the same rule a shelf
  // listing's own `content_kind` follows.
  function openMintInViewer(mintId, contentKind) {
    if (state.mediaListings.some((entry) => entry.mintId === mintId)) {
      openMedia(mintId);
      return;
    }
    if (window.top === window || !homeParentOrigin) {
      showToast(say("marketplace.open_apps_from_home_to_open_items"), true);
      return;
    }
    window.top.postMessage({
      type: "home:open-target",
      target: viewerForListing({ contentKind }),
      query: { mint_id: mintId },
      homeToken,
    }, homeParentOrigin);
  }

  function openMedia(mintId) {
    if (!RUNTIME_CUSTODY_MINT_ID.test(mintId)) {
      return;
    }
    // The viewer follows the item, not the surface it was opened from. Every
    // item used to go to the player, so a picture arrived at a video frame.
    // A held Granted or bought copy is on no shelf (Runtime lists only what
    // this Home can share): its catalog row, which the join names with its
    // mint and kind, is the page's record of it.
    const listing = state.mediaListings.find((entry) => entry.mintId === mintId)
      || state.catalog.find((entry) => entry.mintId === mintId);
    if (!listing) {
      return;
    }
    if (window.top === window || !homeParentOrigin) {
      showToast(say("marketplace.open_marketplace_from_home_to_open_items"), true);
      return;
    }
    window.top.postMessage({
      type: "home:open-target",
      target: viewerForListing(listing),
      query: { mint_id: mintId },
      homeToken,
    }, homeParentOrigin);
  }

  // A shared asset link reaches Runtime as a `token_uri` start (task-9-brief).
  // `legacy_listing: true` is a listing link Runtime still recognises by the
  // old path, and that path is unchanged: it fetches the package and
  // verifies its metadata, its chain record and its content before the item
  // appears on this Home's own shelf. Anything else is a live
  // `ListingObject`, which opens the offer sheet instead -- nothing here
  // decides that an item is genuine either way.
  async function importListing(value) {
    const start = marketListingStartFromInput(value);
    if (!start) {
      showToast(say("marketplace.that_does_not_look_like_a_listing_link"), true);
      return;
    }
    if (importInFlight) {
      return;
    }
    importInFlight = true;
    els.importSubmit.disabled = true;
    els.importSubmit.setAttribute("aria-busy", "true");
    // Card checks and Add share the chain provider. Let current checks finish
    // while the foreground lookup and legacy import take their turns.
    marketReadSlots.pause();
    try {
      // Diagnostic correlation only; Home-token and Runtime checks own authority.
      const actionId = typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? crypto.randomUUID()
        : `listing-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
      const result = await readMarketListing(start, actionId);
      if (result.legacy) {
        const link = start.token_uri;
        if (!link) {
          showToast(say("marketplace.that_item_could_not_be_loaded"), true);
          return;
        }
        const said = await postObjectProvider("import_runtime_custody", { listing_uri: legacyListingUriFromLink(link) }, actionId)
          .then(() => say("marketplace.listing_added"), (error) => { if (error.answer) throw error; });
        if (said) els.importInput.value = "";
        showToast(said || say("marketplace.lost_your_items_show_whether_it_was_added", { lost: LOST }), !said);
        await loadMediaData();
        return;
      }
      els.importInput.value = "";
      noteMarketListingReadability(result.listing);
      openOfferSheet(result.listing);
    } catch (error) {
      showToast(publicError(error.message, say("marketplace.that_listing_could_not_be_added")), true);
    } finally {
      importInFlight = false;
      els.importSubmit.disabled = false;
      els.importSubmit.removeAttribute("aria-busy");
      marketReadSlots.resume();
      render();
    }
  }

  function openInboxFromMarketplace() {
    if (window.top === window || !homeParentOrigin) {
      showToast(say("marketplace.open_marketplace_from_home_to_open_inbox"), true);
      return;
    }
    window.top.postMessage({
      type: "home:open-target",
      target: "inbox",
      homeToken,
    }, homeParentOrigin);
  }

  // The old import path only ever recognised `elastos://`. Both schemes name
  // the same folder CID (D4), so this keeps sending that path exactly the
  // link shape it has always required, whichever scheme a person pasted.
  function legacyListingUriFromLink(link) {
    return `elastos://${link.replace(/^(?:elastos|ipfs):\/\//, "")}`;
  }

  // A purchase is a sequence of waits, and re-issuing the identical buy is how
  // each one is collected: while Runtime answers that it waits, asking again
  // goes on with that attempt. Any other answer, none, or the budget ends it.
  async function buyMedia(mintId) {
    if (!RUNTIME_CUSTODY_MINT_ID.test(mintId)) {
      showToast(say("marketplace.this_item_cannot_be_bought"), true);
      return;
    }
    const pending = pendingMediaBuys.get(mintId);
    if (pending && !pending.paused) {
      return;
    }
    setBuyState(mintId, { kind: "waiting", stage: "", awaitsPerson: false, connectorId: "" });
    const deadline = Date.now() + BUY_POLL_BUDGET_MS;
    try {
      for (;;) {
        try {
          await postObjectProvider("buy", { mint_id: mintId });
          pendingMediaBuys.delete(mintId);
          showToast(say("marketplace.bought_the_item_is_in_your_library"), false);
          await loadMediaData();
          return;
        } catch (error) {
          if (!error.answer) {
            // As in buyOffer. Home's list says what is so.
            await loadMediaData();
            pendingMediaBuys.delete(mintId);
            showToast(say("marketplace.lost_look_at_the_item_before_you_buy_again", { lost: LOST }), true);
            return;
          }
          const outcome = buyOutcomeFromAnswer(error.answer);
          if (outcome.kind === "failed") {
            pendingMediaBuys.delete(mintId);
            showToast(buyRefusalCopy(error.answer) || publicError(error.message, say("marketplace.the_purchase_did_not_finish")), true);
            return;
          }
          if (outcome.kind === "declined") {
            // The person answered. Nothing here asks again on their behalf.
            setBuyState(mintId, outcome);
            return;
          }
          if (outcome.stage === "external_wallet_result" || Date.now() > deadline) {
            setBuyState(mintId, { ...outcome, paused: true });
            return;
          }
          setBuyState(mintId, outcome);
          await pause(BUY_POLL_MS);
        }
      }
    } finally {
      render();
    }
  }

  // Only Home's own refusal says that there is no copy.
  const LOST_COPY_COPY = say("marketplace.lost_library_shows_whether_the_copy_is_there", { lost: LOST });

  // Runtime reads the chain to see that the item is theirs, builds the copy
  // again and files it in Library. Nothing here decides ownership.
  async function downloadOwnedCopy(mintId) {
    if (!RUNTIME_CUSTODY_MINT_ID.test(mintId) || pendingDownloads.has(mintId)) {
      flushDeferredSectionsRender();
      return;
    }
    pendingDownloads.add(mintId);
    render();
    try {
      await postObjectProvider("download_owned_copy", { mint_id: mintId });
      showToast(DOWNLOAD_SAVED_COPY, false);
    } catch (error) {
      if (!error.answer) showToast(LOST_COPY_COPY, true);
      else showToast(downloadRefusalCopy(error), true);
    } finally {
      pendingDownloads.delete(mintId);
      render();
    }
  }

  // A held market item's copy, asked for by its item. Runtime adopts the item
  // first when the chain grants it to this account, and never pays. While the
  // download runs, every control for the item says so.
  // `open` is a card's Open: the copy, once built, opens in its viewer.
  async function downloadMarketCopy(item, { open = false } = {}) {
    const key = catalogLedgerKey(item);
    if (pendingMarketDownloads.has(key)) {
      return;
    }
    pendingMarketDownloads.add(key);
    render();
    renderOfferSheetIfShowing(item);
    try {
      const answer = await postObjectProvider("download_owned_copy", { item: marketItemClaim(item) });
      if (open && answer && RUNTIME_CUSTODY_MINT_ID.test(String(answer.mint_id || ""))) {
        openMintInViewer(answer.mint_id, answer.content_kind);
      } else {
        showToast(DOWNLOAD_SAVED_COPY, false);
      }
      if (offerSheetShowingItem(item)) {
        closeDetail();
      }
      await Promise.all([loadMediaData(), state.catalogLoaded ? loadCatalogItems({ kept: true }) : Promise.resolve()]);
    } catch (error) {
      // This Home cannot reach the item's pool: the card stops offering what
      // can only be refused, as it would after a listing read said so.
      if (error && error.answer && error.answer.code === "custody_elsewhere") {
        markListingCustodyUnresolved({ item });
      }
      if (!error.answer) showToast(LOST_COPY_COPY, true);
      else showToast(downloadRefusalCopy(error), true);
    } finally {
      pendingMarketDownloads.delete(key);
      render();
      renderOfferSheetIfShowing(item);
    }
  }

  function setBuyState(mintId, outcome) {
    pendingMediaBuys.set(mintId, outcome);
    render();
  }

  // The sheet and cards repaint while their buy polls. This one dialog stays
  // mounted so the text and focus survive, and holds the exact effect it opened for.
  function openPurchaseReplacement(target) {
    if (!target.isConnected) return;
    const { mint, seller } = target.dataset;
    const listing = seller ? currentOfferListing : null;
    if (seller && !listing) return;
    const readState = listing
      ? () => offerBuyStateFor(listing, seller)
      : () => pendingMediaBuys.get(mint);
    const effectId = readState()?.feeReplacementEffectId;
    const dialog = els.feeReplacementDialog;
    if (!effectId || !dialog || dialog.open) return;
    const form = dialog.querySelector("form");
    const submit = form.querySelector("button[type=submit]");
    const status = form.querySelector("[role=status]");
    form.reset();
    status.textContent = "";
    submit.disabled = false;
    const close = () => dialog.close();
    form.querySelector("[data-close-replacement]").onclick = close;
    const send = async (event) => {
      event.preventDefault();
      if (submit.disabled) return;
      if (readState()?.feeReplacementEffectId !== effectId) {
        status.textContent = say("marketplace.this_purchase_is_no_longer_waiting_for_that");
        return;
      }
      const replacementHash = form.elements.replacement_hash.value.trim();
      if (!/^0x[0-9a-fA-F]{64}$/.test(replacementHash)) {
        status.textContent = say("marketplace.enter_a_transaction_hash_with_0x_followed_by");
        return;
      }
      submit.disabled = true;
      status.textContent = say("marketplace.checking_the_replacement_transaction");
      try {
        const response = await fetch("/api/apps/protected-content/fee-replacement", {
          method: "POST",
          headers: { "content-type": "application/json", "x-elastos-home-token": homeToken },
          body: JSON.stringify({ effect_id: effectId, replacement_hash: replacementHash }),
        });
        const body = await response.json();
        if (!response.ok || body.status !== "verified") {
          if (form.onsubmit !== send || !dialog.open) return;
          status.textContent = feeReplacementStatusCopy(body);
          submit.disabled = false;
          return;
        }
      } catch {
        if (form.onsubmit !== send || !dialog.open) return;
        status.textContent = feeReplacementStatusCopy(null);
        submit.disabled = false;
        return;
      }
      if (form.onsubmit !== send || !dialog.open) return;
      close();
      const waiting = readState();
      if (waiting?.feeReplacementEffectId === effectId) {
        showToast(say("marketplace.replacement_verified_checking_the_purchase"), false);
      }
      if (waiting?.feeReplacementEffectId === effectId && waiting.paused) {
        if (listing) void buyOffer(listing, waiting.offer);
        else void buyMedia(mint);
      }
    };
    form.onsubmit = send;
    dialog.onclose = () => {
      if (dialog.open) return;
      if (target.isConnected) {
        target.focus();
      } else if (!listing || offerSheetShowingItem(listing.item)) {
        const next = [...document.querySelectorAll("[data-action='replace-buy-hash']")].find(
          (node) => node.dataset.mint === mint && node.dataset.seller === seller,
        );
        (next || (listing ? els.detailContent.querySelector("[data-action='close-detail']") : null))?.focus();
      }
    };
    dialog.showModal();
  }

  // Built once, when somebody first wants it, so what a person typed there stays
  // while the page is open. Most people never ask for it.
  let paidAppsSheet = null;
  function paidApps() {
    paidAppsSheet ||= import("./src/paid-apps.js").then(({ mountPaidApps }) => mountPaidApps({
      dialog: document.querySelector("#paid-apps-dialog"),
      fetch: (...args) => fetch(...args),
      getToken: () => homeToken,
      openWallet: openWalletForApproval,
      access: { need: () => state.webAccess, read: readWebAccess, allow: allowWebAccess, refusal: notAllowedText },
    })).catch((error) => {
      paidAppsSheet = null; // the next press tries again
      throw error;
    });
    return paidAppsSheet;
  }

  async function openPaidApps() {
    try {
      const sheet = await paidApps();
      // Somebody who opened something else meanwhile stays there.
      if (!document.querySelector("dialog[open]")) sheet.open();
    } catch {
      showToast(say("marketplace.home_did_not_answer_try_again"), true);
    }
  }

  // From the price of a paid app: one press, and then its price.
  async function turnOnPaidApps(target, appId) {
    if (target.getAttribute("aria-disabled") === "true") return;
    target.setAttribute("aria-disabled", "true");
    target.textContent = say("marketplace.one_moment");
    const sheet = await paidApps().catch(() => null);
    const done = await sheet?.turnOn();
    if (!done) showToast(sheet?.refusal() || say("marketplace.paid_apps_are_still_off_try_again"), true);
    render();
    const app = foundApp(appId);
    if (app && shownFound === appId) await lookAtPass(app);
  }

  function openWalletForApproval() {
    if (window.top === window || !homeParentOrigin) {
      showToast(say("marketplace.open_apps_from_home_to_reach_your_wallet"), true);
      return;
    }
    // With a query, Home takes this for the choice of a wallet connection.
    window.top.postMessage({ type: "home:open-target", target: "wallet", homeToken }, homeParentOrigin);
  }

  const REMOVE_QUESTION_GUARD_MS = 500;

  function requestHomePasskeyStepUp(operation, request) {
    return new Promise((resolve, reject) => {
      if (!homeToken || !homeParentOrigin || !window.top || window.top === window) {
        reject(new Error(say.english("marketplace.open_marketplace_from_home_to_confirm_this")));
        return;
      }
      const requestId = window.crypto?.randomUUID?.()
        || `passkey-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      const finish = (error, token) => {
        window.removeEventListener("message", receive);
        window.clearTimeout(timer);
        if (error) reject(error);
        else resolve(token);
      };
      const receive = (event) => {
        if (event.origin !== homeParentOrigin || event.source !== window.top) return;
        const result = event.data;
        if (
          result?.type !== "elastos.home.passkey-step-up.result/v1" ||
          result.requestId !== requestId
        ) return;
        const stepUpToken = typeof result.stepUpToken === "string" ? result.stepUpToken.trim() : "";
        const expectedKeys = stepUpToken
          ? ["requestId", "stepUpToken", "type"]
          : ["error", "requestId", "type"];
        const actualKeys = result && typeof result === "object" && !Array.isArray(result)
          ? Object.keys(result).sort()
          : [];
        if (
          actualKeys.length !== expectedKeys.length ||
          !actualKeys.every((key, index) => key === expectedKeys[index])
        ) {
          finish(new Error(say.english("marketplace.passkey_confirmation_returned_an_invalid")));
          return;
        }
        finish(
          stepUpToken ? null : new Error(result.error || say.english("marketplace.passkey_confirmation_was_refused")),
          stepUpToken,
        );
      };
      window.addEventListener("message", receive);
      const timer = window.setTimeout(
        () => finish(new Error(say.english("marketplace.passkey_confirmation_timed_out"))),
        120000,
      );
      window.top.postMessage({
        type: "elastos.home.passkey-step-up.request/v1",
        homeToken,
        operation,
        request,
        requestId,
      }, homeParentOrigin);
    });
  }

  async function connectDefaultHostingPool(ledger, tokenId) {
    if (defaultPoolConnectPending) return;
    defaultPoolConnectPending = true;
    const request = { schema: DEFAULT_POOL_CONNECT_SCHEMA };
    try {
      const stepUpToken = await requestHomePasskeyStepUp(DEFAULT_POOL_CONNECT_OPERATION, request);
      const response = await fetch(DEFAULT_POOL_CONNECT_API, {
        method: "POST",
        headers: {
          accept: "application/json",
          "content-type": "application/json",
          "x-elastos-home-token": homeToken,
        },
        body: JSON.stringify({ ...request, step_up_token: stepUpToken }),
      });
      const body = await response.json().catch(() => ({}));
      if (!response.ok || body.configured !== true) {
        throw new Error(body.detail || body.error || say.english("marketplace.the_default_hosting_pool_could_not_be"));
      }
      const key = catalogLedgerKey({ ledger, tokenId });
      accessWatch.forget(key);
      await openCatalogPurchase(ledger, tokenId);
      showToast(body.connected === true ? say("marketplace.default_hosting_pool_connected") : say("marketplace.this_home_already_uses_the_default_hosting"), false);
    } catch (error) {
      showToast(String(error?.message || say("marketplace.the_default_hosting_pool_could_not_be")), true);
    } finally {
      defaultPoolConnectPending = false;
    }
  }

  function bindAppActions(root) {
    bindRasterIconFallbacks(root);
    root.querySelectorAll("[data-action]").forEach((node) => {
      if (node.dataset.bound === "true") {
        return;
      }
      node.dataset.bound = "true";
      node.addEventListener("click", (event) => {
        const target = event.currentTarget;
        const action = target.dataset.action;
        const appId = target.dataset.app;
        if (action !== "detail") {
          event.stopPropagation();
        }
        if (action === "detail" || action === "model-detail") {
          if (target instanceof HTMLElement) {
            target.focus();
          }
          showAppDetail(appId);
        }
        if (action === "shared-detail") {
          if (target instanceof HTMLElement) {
            target.focus();
          }
          showSharedModelDetail(target.dataset.offer);
        }
        if (action === "open") {
          closeDetail();
          openApp(appId);
        }
        if (action === "found-detail") {
          target.focus();
          showFoundDetail(appId);
        }
        if (action === "install-found") {
          installFound(appId);
        }
        if (action === "service-detail") {
          target.focus();
          showServiceDetail(target.dataset.service);
        }
        if (action === "remove-service" || action === "remove-service-files") {
          // The first press asks. The second one, on the same button, removes.
          const files = action === "remove-service-files";
          if (target.dataset.sure === "true") {
            removeShownService(files);
          } else {
            target.dataset.sure = "true";
            target.textContent = files ? say("marketplace.remove_it_and_delete_its_files") : say("marketplace.remove_this_service");
          }
        }
        if (action === "webspace-detail") {
          target.focus();
          showWebspaceDetail(target.dataset.webspace);
        }
        if (action === "remove-webspace") {
          // The first press asks. The second one, on the same button, ends it.
          if (target.dataset.sure === "true") {
            removeShownWebspace();
          } else {
            target.dataset.sure = "true";
            target.textContent = say("marketplace.end_it_everybody_keeps_their_own_things");
          }
        }
        if (action === "ask-publisher") {
          askPublisher();
        }
        if (action === "turn-on-paid-apps") {
          turnOnPaidApps(target, appId);
        }
        if (action === "look-at-pass") {
          const app = foundApp(appId);
          if (app && shownFound === appId) lookAtPass(app);
        }
        if (action === "buy-pass") {
          pressBuyPass(appId, target.dataset.offer);
        }
        if (action === "remove-installed") {
          // The first press asks. A later one, on the same button, removes.
          // The second half of a double-click is no answer to the question.
          if (!target.dataset.askedAt) {
            target.dataset.askedAt = String(event.timeStamp);
            target.textContent = say("marketplace.remove_this_app");
          } else if (event.timeStamp - Number(target.dataset.askedAt) >= REMOVE_QUESTION_GUARD_MS) {
            removeInstalled();
          }
        }
        if (action === "retry") {
          state.appLoading = true;
          state.appLoadError = null;
          renderSurfaceState();
          loadCatalogData()
            .then(render)
            .catch((error) => {
              showToast(publicError(error.message, say("marketplace.couldnt_load_apps")), true);
            });
        }
        if (action === "retry-media") {
          state.mediaLoading = true;
          state.mediaLoadError = null;
          renderSurfaceState();
          loadMediaData()
            .then(render)
            .catch((error) => {
              showToast(publicError(error.message, say("marketplace.couldnt_load_your_items")), true);
            });
        }
        if (action === "refresh-media") {
          closeCardMenus({ flush: false });
          refreshMediaSurface(target);
        }
        if (action === "retry-market") {
          if (state.catalogLoading) {
            return;
          }
          const reading = loadCatalogItems();
          renderSections({ force: true });
          reading.then(() => {
            render();
            // The button that was pressed is gone; focus goes to the one that
            // replaced it, or to the tab this surface belongs to.
            const next = els.storeSections.querySelector("[data-action='retry-market']")
              || els.mediaTabs.querySelector("[data-media-tab='explore']");
            next?.focus();
          });
        }
        if (action === "card-menu") {
          // One menu open at a time, and the control says which state it is
          // in so a screen reader is told the same thing the arrow shows.
          const open = target.getAttribute("aria-expanded") === "true";
          closeCardMenus({ flush: false });
          if (!open) {
            openCardMenu(target);
          } else {
            flushDeferredSectionsRender();
          }
        }
        if (action === "open-creator") {
          openApp(CREATOR_CAPSULE_ID);
        }
        if (action === "open-inbox") {
          openInboxFromMarketplace();
        }
        if (action === "explore-filter") {
          state.exploreFilter = String(target.dataset.filter || "all");
          state.exploreGroup = "";
          renderSections({ force: true });
        }
        if (action === "explore-more") {
          state.exploreGroup = String(target.dataset.group || "");
          renderSections({ force: true });
        }
        if (action === "explore-all") {
          state.exploreGroup = "";
          renderSections({ force: true });
        }
        if (action === "allow-web-access" && state.webAccess) {
          target.disabled = true;
          allowWebAccess()
            .then(render)
            .catch((error) => {
              target.disabled = false;
              showToast(notAllowedText(error), true);
            });
        }
        if (action === "retry-shops") {
          loadShopsData().then(render).catch((error) => {
            showToast(publicError(error.message, say("marketplace.couldnt_load_channels")), true);
          });
        }
        if (action === "approve-shops") {
          // Approving is the Inbox's job, not this page's: it is an operator
          // decision about letting this Home talk to an outside service, and
          // it is recorded there with who allowed it. Asking for the list
          // already raised the request, so this says where it is waiting and
          // then becomes the way back.
          if (state.shopsAwaitingApproval) {
            loadShopsData().then(render).catch((error) => {
              showToast(publicError(error.message, say("marketplace.couldnt_load_channels")), true);
            });
            return;
          }
          state.shopsAwaitingApproval = true;
          renderSections({ force: true });
        }
        if (action === "see-all") {
          selectDestination(target.dataset.destination);
          // The page is another one now, and its name says which.
          els.storeTitle.tabIndex = -1;
          els.storeTitle.focus();
        }
        if (action === "buy-media") {
          showBuyConfirmation(target.dataset.mint);
        }
        if (action === "confirm-buy") {
          const mintId = target.dataset.mint;
          closeDetail();
          if (pendingMediaBuys.get(mintId)?.kind === "declined") {
            pendingMediaBuys.delete(mintId);
          }
          buyMedia(mintId);
        }
        if (action === "open-wallet") {
          openWalletForApproval();
        }
        if (action === "connect-default-pool") {
          void connectDefaultHostingPool(target.dataset.ledger, target.dataset.token);
        }
        if (action === "retry-access") {
          // One card's failed read, asked again now (D5, STAB-26).
          finalityWatch.askAgain(target.dataset.accessKey);
          accessWatch.forget(target.dataset.accessKey);
        }
        if (action === "share-listing") {
          closeCardMenus();
          showShareListing(target.dataset.mint);
        }
        if (action === "resume-buy") {
          buyMedia(target.dataset.mint);
        }
        if (action === "replace-buy-hash") {
          openPurchaseReplacement(target);
        }
        if (action === "download-copy") {
          closeCardMenus({ flush: false });
          downloadOwnedCopy(target.dataset.mint);
        }
        if (action === "download-market-copy") {
          // The sheet names the item it is showing; a catalog row names the
          // item this page read a listing for under its ledger and token id.
          const item = els.detailContent.contains(target) && currentOfferListing
            ? currentOfferListing.item
            : marketAssetItems.get(catalogLedgerKey({ ledger: target.dataset.ledger, tokenId: target.dataset.token }));
          if (item) {
            downloadMarketCopy(item);
          }
        }
        if (action === "open-media") {
          openMedia(target.dataset.mint);
        }
        if (action === "buy-listing" || action === "view-offers") {
          if (els.detailContent.contains(target)) closeDetail();
          buyCatalogItem(target.dataset.ledger, target.dataset.token);
        }
        if (action === "view-listing") {
          viewCatalogItem(target.dataset.ledger, target.dataset.token);
        }
        if (action === "open-listing") {
          openCatalogPurchase(target.dataset.ledger, target.dataset.token);
        }
        if (action === "open-market-item") {
          const item = marketAssetItems.get(catalogLedgerKey({ ledger: target.dataset.ledger, tokenId: target.dataset.token }));
          if (item) {
            downloadMarketCopy(item, { open: true });
          }
        }
        if (action === "item-details") {
          showCatalogDetails(target.dataset.ledger, target.dataset.token);
        }
        if (action === "buy-offer" && currentOfferListing) {
          const seller = target.dataset.seller;
          // A purchase Runtime recorded for this seller continues on the
          // recorded terms; anything else buys the row's live offer.
          const inProgress = offerItemPurchaseInProgress(currentOfferListing);
          const offer = inProgress?.recorded && inProgress.seller === seller
            ? inProgress.recorded
            : currentOfferListing.offers.find((entry) => entry.seller === seller && !entry._gone);
          if (offer) {
            buyOffer(currentOfferListing, offer);
          }
        }
        if (action === "close-detail") {
          closeDetail();
        }
        if (action === "use-shared-model" && REMOTE_MODEL_ID.test(target.dataset.offer || "")
            && state.sharedModels.some(model => model.id === target.dataset.offer)) {
          closeDetail();
          window.top.postMessage({ type: "home:open-target", target: "assistant", query: { offer_id: target.dataset.offer }, homeToken }, homeParentOrigin);
        }
      });
      node.addEventListener("keydown", (event) => {
        if (event.target === node && (event.key === "Enter" || event.key === " ")
            && ["detail", "model-detail", "shared-detail", "found-detail", "service-detail", "webspace-detail"].includes(node.dataset.action)) {
          event.preventDefault();
          if (node.dataset.action === "shared-detail") showSharedModelDetail(node.dataset.offer);
          else if (node.dataset.action === "found-detail") showFoundDetail(node.dataset.app);
          else if (node.dataset.action === "service-detail") showServiceDetail(node.dataset.service);
          else if (node.dataset.action === "webspace-detail") showWebspaceDetail(node.dataset.webspace);
          else showAppDetail(node.dataset.app);
        }
      });
    });
  }

  // A menu stays open only while it is being used. Anywhere else, Escape and
  // the next click close it -- including a click on the control that opened
  // it, which is what makes it a toggle.
  function cardMenuTrigger(mintId) {
    return Array.from(els.storeSections.querySelectorAll('[data-action="card-menu"]'))
      .find(button => button.dataset.mint === mintId);
  }

  function openCardMenu(trigger) {
    const menu = trigger.parentElement.querySelector(".menu-list");
    menu.hidden = false;
    trigger.setAttribute("aria-expanded", "true");
  }

  function closeCardMenus({ flush = true, asyncFlush = false } = {}) {
    const openMenus = [...document.querySelectorAll(".menu-list:not([hidden])")];
    openMenus.forEach((menu) => {
      const container = menu.closest(".menu");
      if (!asyncFlush && container?.contains(document.activeElement)) {
        container.querySelector('[data-action="card-menu"]')?.focus({ preventScroll: true });
      }
      menu.hidden = true;
    });
    document.querySelectorAll('[data-action="card-menu"][aria-expanded="true"]').forEach((control) => {
      control.setAttribute("aria-expanded", "false");
    });
    if (flush && openMenus.length) {
      flushDeferredSectionsRender({ async: asyncFlush });
    }
  }

  function bindRasterIconFallbacks(root) {
    root.querySelectorAll(".app-icon-raster").forEach((container) => {
      if (container.dataset.iconFallbackBound === "true") {
        return;
      }
      container.dataset.iconFallbackBound = "true";
      const image = container.querySelector(".app-icon-img");
      const glyph = container.querySelector(".app-icon-glyph");
      if (!image || !glyph) {
        return;
      }
      // A cover in flight leaves the frame shimmering rather than blank: the
      // fetch goes to this Home's node and then, for anything it does not
      // already hold, out to the network, which is not instant.
      const settle = () => {
        image.removeAttribute("data-cover");
        container.classList.remove("thumb-pending");
      };
      // A cover read from the content store has no source until it arrives.
      if (image.complete && !image.dataset.contentCid) {
        settle();
      } else {
        image.addEventListener("load", settle, { once: true });
      }
      image.addEventListener("error", () => {
        settle();
        // An inline style rather than the `hidden` attribute alone. A
        // stylesheet that gives the image its own `display` outranks the
        // browser's `[hidden]` rule, which is how a dead image once stayed on
        // screen beside the glyph that replaced it -- and the design's own
        // stylesheet does exactly that, for both shapes.
        image.hidden = true;
        image.style.display = "none";
        glyph.hidden = false;
        container.classList.remove("app-icon-raster");
      });
    });
    hydrateContentImages(root, contentReader);
  }

  function emptyState(title, description, icon) {
    return `
      <div class="empty-state">
        <div class="empty-icon">${icon}</div>
        <div class="empty-title">${escapeHtml(title)}</div>
        ${description ? `<div class="empty-description">${escapeHtml(description)}</div>` : ""}
      </div>
    `;
  }

  function catalogErrorMessage(response, payload) {
    if (response.status === 404) {
      return say("marketplace.apps_and_services_are_unavailable_update");
    }
    return publicError(payload.error || payload.message, say("marketplace.apps_and_services_could_not_be_loaded"));
  }

  async function fetchWithTimeout(url, init = {}, timeoutMs = 15_000) {
    if (init && init.signal) {
      return fetch(url, init);
    }
    const controller = typeof AbortController === "function" ? new AbortController() : null;
    const timer = controller
      ? setTimeout(() => controller.abort(), timeoutMs)
      : 0;
    try {
      return await fetch(
        url,
        controller ? { ...init, signal: controller.signal } : init,
      );
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  async function postObjectProvider(operation, payload, actionId) {
    const timeoutMs = operation === "list_runtime_custody" ? 15_000 : 0;
    const requestInit = {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-elastos-home-token": homeToken,
        ...(actionId ? { "x-elastos-action-id": actionId } : {}),
      },
      body: JSON.stringify(payload),
    };
    const response = timeoutMs > 0 && typeof fetchWithTimeout === "function"
      ? await fetchWithTimeout(`/api/provider/object/${operation}`, requestInit, timeoutMs)
      : await fetch(`/api/provider/object/${operation}`, requestInit);
    const data = await response.json().catch((error) => { if (response.ok) throw error; return {}; });
    if (!response.ok) {
      throw providerFailure(response, data);
    }
    if (data && typeof data === "object" && data.status === "error") {
      throw providerFailure(response, data.error || data);
    }
    return data && typeof data === "object" && "data" in data ? data.data : data;
  }

  // The sentence is for a person; the answer beside it is for this app. A
  // refusal that carries its state as data is how the app decides what to
  // offer, instead of matching words written to be read.
  function providerFailure(response, answer) {
    const failure = new Error(providerErrorMessage(response, answer));
    failure.answer = answer && typeof answer === "object" ? answer : {};
    return failure;
  }

  function providerErrorMessage(response, payload) {
    if (response.status === 404) {
      return say("marketplace.protected_items_are_unavailable_update");
    }
    return publicError(payload.error || payload.message, say("marketplace.your_items_could_not_be_loaded"));
  }

  function publicDescription(capsule) {
    const description = String(capsule.description || "").trim();
    const role = String(capsule.role || "app").toLowerCase();
    const title = publicTitle(capsule);
    if (description && !/\b(runtime|capsules?|providers?|projection|schema|derived facts?|boundary|capability surface|affordances?|host-loaded|structured home intents?)\b/i.test(description)) {
      return description;
    }
    if (role === "viewer") return say("marketplace.title_opens_compatible_files_and_content", { title });
    if (role === "content") return say("marketplace.title_content", { title });
    return say("marketplace.title_app", { title });
  }

  function publicTitle(capsule) {
    const role = String(capsule?.role || "app").toLowerCase();
    let title = String(capsule?.title || titleCase(capsule?.name || say("marketplace.app"))).trim();
    title = title
      .replace(/\bDid\b/g, "DID")
      .replace(/\bIpfs\b/g, "IPFS")
      .replace(/\bGba\b/g, "GBA");
    if (role === "provider") {
      title = title.replace(/\s+(Provider|Adapter)$/i, "").trim();
    }
    return title || (role === "provider" ? say("marketplace.service") : say("marketplace.app"));
  }

  function publicError(value, fallback) {
    const message = String(value || "").trim();
    if (!message || /\b(schema|projection|provider|adapter|capability|affordance|runtime|runtime-owned|launch token|hostcall|request failed|failed to fetch|unauthorized|forbidden|[45]\d\d)\b|engine_[a-z_]+|\bcustody\b|\bpool\b|eligible storage|decrypt server/i.test(message)) {
      return fallback;
    }
    return message;
  }

  function badgeLabel(badge) {
    const labels = {
      app: say("marketplace.app"),
      viewer: say("marketplace.viewer"),
      content: say("marketplace.content"),
      ddrm: "dDRM",
      wallet: say("marketplace.wallet"),
      installed: say("marketplace.installed"),
    };
    return labels[badge] || titleCase(badge);
  }

  function roleLabel(role) {
    const labels = { app: say("marketplace.app"), viewer: say("marketplace.viewer"), content: say("marketplace.content") };
    return labels[String(role || "").toLowerCase()] || say("marketplace.app");
  }

  function showToast(message, isError = false) {
    els.toast.textContent = say.again(message);
    els.toast.classList.toggle("error", isError);
    els.toast.classList.add("visible");
    window.clearTimeout(showToast.timer);
    showToast.timer = window.setTimeout(() => {
      els.toast.classList.remove("visible");
    }, 3200);
  }

  function titleCase(value) {
    return String(value || "")
      .split(/[-_\s]+/)
      .filter(Boolean)
      .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
      .join(" ");
  }

  function escapeHtml(value) {
    return String(value || "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#039;");
  }

  function outsideNameHtml(value) {
    return elastosSheet.nameHtml(value);
  }

  function escapeAttr(value) {
    return escapeHtml(value);
  }
})();
