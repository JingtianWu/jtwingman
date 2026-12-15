import { EventEmitter, getEventListeners } from "node:events";
import { createDeferred } from "#host/extension-shared";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  type BrowserMockBundle,
  setupPwSessionConnectionTest,
} from "./pw-session.connection.test-support.js";

const { connectOverCdpSpy, getChromeWebSocketUrlSpy, markPageRefBlocked, markTargetBlocked, pwAi } =
  setupPwSessionConnectionTest();

const {
  closePageByTargetIdViaPlaywright,
  focusPageByTargetIdViaPlaywright,
  listPagesViaPlaywright,
} = pwAi;

const cdpUrl = "http://127.0.0.1:9222";

function makePageEnumerationBrowser(
  specs: Array<{
    targetId: string;
    title: string;
    url: string;
    readTitle?: () => Promise<string>;
    readTargetInfo?: () => Promise<{ targetInfo: { targetId: string; title: string } }>;
    isClosed?: () => boolean;
    detach?: () => Promise<void>;
  }>,
): BrowserMockBundle & {
  pages: import("playwright-core").Page[];
  newCDPSession: ReturnType<typeof vi.fn>;
  contextEvents: EventEmitter;
  browserEvents: EventEmitter;
  pageEvents: EventEmitter[];
} {
  const browserClose = vi.fn(async () => {});
  const specByPage = new WeakMap<import("playwright-core").Page, (typeof specs)[number]>();
  const pageEvents: EventEmitter[] = [];
  const pages = specs.map((spec) => {
    const events = new EventEmitter();
    pageEvents.push(events);
    const page = {
      on: events.on.bind(events),
      off: events.off.bind(events),
      context: () => context,
      title: vi.fn(spec.readTitle ?? (async () => spec.title)),
      url: vi.fn(() => spec.url),
      isClosed: spec.isClosed ?? (() => false),
    } as unknown as import("playwright-core").Page;
    specByPage.set(page, spec);
    return page;
  });
  const newCDPSession = vi.fn(async (page: import("playwright-core").Page) => {
    const spec = specByPage.get(page);
    if (!spec) {
      throw new Error("unexpected page");
    }
    return {
      send: vi.fn(async (method: string) => {
        if (method !== "Target.getTargetInfo") {
          return {};
        }
        return await (spec.readTargetInfo?.() ??
          Promise.resolve({ targetInfo: { targetId: spec.targetId, title: spec.title } }));
      }),
      detach: vi.fn(spec.detach ?? (async () => {})),
    };
  });
  const contextEvents = new EventEmitter();
  const browserEvents = new EventEmitter();
  const context = {
    pages: () => pages.filter((page) => !page.isClosed()),
    on: contextEvents.on.bind(contextEvents),
    off: contextEvents.off.bind(contextEvents),
    newCDPSession,
  } as unknown as import("playwright-core").BrowserContext;
  const browser = {
    contexts: () => [context],
    on: browserEvents.on.bind(browserEvents),
    off: browserEvents.off.bind(browserEvents),
    close: browserClose,
    isConnected: vi.fn(() => true),
    newBrowserCDPSession: vi.fn(async () => ({
      send: vi.fn(async () => ({
        targetInfos: specs
          .filter((spec) => !spec.isClosed?.())
          .map((spec) => ({ targetId: spec.targetId, type: "page" })),
      })),
      detach: vi.fn(async () => {}),
    })),
  } as unknown as import("playwright-core").Browser;

  return { browser, browserClose, pages, newCDPSession, contextEvents, browserEvents, pageEvents };
}

beforeEach(() => {
  getChromeWebSocketUrlSpy.mockResolvedValue(null);
});

describe("pw-session page enumeration", () => {
  it("lists healthy pages without awaiting a wedged page title", async () => {
    vi.useFakeTimers();
    const fixture = makePageEnumerationBrowser([
      {
        targetId: "WEDGED",
        title: "Wedged",
        url: "https://wedged.example",
        readTitle: () => new Promise<string>(() => {}),
      },
      {
        targetId: "HEALTHY",
        title: "Healthy title",
        url: "https://healthy.example",
      },
    ]);
    connectOverCdpSpy.mockResolvedValue(fixture.browser);

    let listed: Awaited<ReturnType<typeof listPagesViaPlaywright>> | undefined;
    void listPagesViaPlaywright({ cdpUrl }).then((pages) => {
      listed = pages;
    });
    await vi.advanceTimersByTimeAsync(100);

    expect(listed).toEqual([
      {
        targetId: "WEDGED",
        title: "Wedged",
        url: "https://wedged.example",
        type: "page",
      },
      {
        targetId: "HEALTHY",
        title: "Healthy title",
        url: "https://healthy.example",
        type: "page",
      },
    ]);
  });

  it("times out stuck target-info reads in one window and shares them across enumerations", async () => {
    vi.useFakeTimers();
    const fixture = makePageEnumerationBrowser([
      {
        targetId: "STUCK_A",
        title: "Stuck A",
        url: "https://stuck-a.example",
        readTargetInfo: () => new Promise(() => {}),
        detach: () => new Promise(() => {}),
      },
      {
        targetId: "STUCK_B",
        title: "Stuck B",
        url: "https://stuck-b.example",
        readTargetInfo: () => new Promise(() => {}),
        detach: () => new Promise(() => {}),
      },
      {
        targetId: "HEALTHY",
        title: "Healthy title",
        url: "https://healthy.example",
      },
    ]);
    connectOverCdpSpy.mockResolvedValue(fixture.browser);

    let listed: Array<Awaited<ReturnType<typeof listPagesViaPlaywright>>> | undefined;
    void Promise.all([listPagesViaPlaywright({ cdpUrl }), listPagesViaPlaywright({ cdpUrl })]).then(
      (pages) => {
        listed = pages;
      },
    );
    await vi.advanceTimersByTimeAsync(2_000);

    expect(listed).toEqual([
      [
        {
          targetId: "HEALTHY",
          title: "Healthy title",
          url: "https://healthy.example",
          type: "page",
        },
      ],
      [
        {
          targetId: "HEALTHY",
          title: "Healthy title",
          url: "https://healthy.example",
          type: "page",
        },
      ],
    ]);
    expect(
      fixture.pages
        .slice(0, 2)
        .map(
          (page) =>
            fixture.newCDPSession.mock.calls.filter(([candidate]) => candidate === page).length,
        ),
    ).toEqual([1, 1]);
  });

  it("reports unavailable when every accessible page identity is unresolved", async () => {
    vi.useFakeTimers();
    const fixture = makePageEnumerationBrowser([
      {
        targetId: "STUCK_A",
        title: "Stuck A",
        url: "https://stuck-a.example",
        readTargetInfo: () => new Promise(() => {}),
      },
      {
        targetId: "STUCK_B",
        title: "Stuck B",
        url: "https://stuck-b.example",
        readTargetInfo: () => new Promise(() => {}),
      },
    ]);
    connectOverCdpSpy.mockResolvedValue(fixture.browser);

    const listing = listPagesViaPlaywright({ cdpUrl });
    const unavailable = expect(listing).rejects.toThrow(/target identities.*unavailable/i);
    await vi.advanceTimersByTimeAsync(2_000);

    await unavailable;
  });
  it.each([
    ["focus", focusPageByTargetIdViaPlaywright, "bringToFront"],
    ["close", closePageByTargetIdViaPlaywright, "close"],
  ] as const)(
    "does not %s after cancellation during target resolution",
    async (_name, run, method) => {
      const targetInfoStarted = createDeferred<void>();
      const targetInfoReleased = createDeferred<void>();
      const fixture = makePageEnumerationBrowser([
        {
          targetId: "T1",
          title: "Tab 1",
          url: "https://example.com",
          readTargetInfo: async () => {
            targetInfoStarted.resolve();
            await targetInfoReleased.promise;
            return { targetInfo: { targetId: "T1", title: "Tab 1" } };
          },
        },
      ]);
      const finalIo = vi.fn(async () => {});
      Object.assign(fixture.pages[0]!, { [method]: finalIo });
      connectOverCdpSpy.mockResolvedValue(fixture.browser);

      const controller = new AbortController();
      const operation = run({
        cdpUrl,
        targetId: "T1",
        signal: controller.signal,
      });
      await targetInfoStarted.promise;
      controller.abort(new Error("cancelled target resolution"));
      targetInfoReleased.resolve();

      await expect(operation).rejects.toThrow("cancelled target resolution");
      expect(finalIo).not.toHaveBeenCalled();
    },
  );
});
