import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { getAttachmentDataUrl } from "../attachments/attachment-payload-store.ts";
import { JtComposer, type ComposerSubmission } from "./jt-composer";

afterEach(() => document.body.replaceChildren());

async function setup() {
  const composer = new JtComposer();
  composer.ready = true;
  composer.showThread("A");
  document.body.append(composer);
  await composer.updateComplete;
  const field = composer.querySelector("textarea")!;
  const type = (text: string) => {
    field.value = text;
    field.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const send = () => {
    let submission!: ComposerSubmission;
    composer.addEventListener("send", (event) => {
      submission = (event as CustomEvent<ComposerSubmission>).detail;
    }, { once: true });
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    return submission;
  };
  return { composer, field, type, send };
}

it("clears the composer at send and keeps each conversation's draft across a switch", async () => {
  const { composer, field, type, send } = await setup();
  type("for A");
  const submitted = send();
  expect(field.value).toBe("");
  composer.showThread("B");
  type("for B");
  composer.showThread("A");
  expect(field.value).toBe("");
  composer.showThread("B");
  composer.accept(submitted);
  expect(field.value).toBe("for B");
});

it("leaves a newer draft alone when the earlier send is accepted, including identical text typed again", async () => {
  const { composer, field, type, send } = await setup();
  type("first");
  const submitted = send();
  type("first");
  composer.accept(submitted);
  expect(field.value).toBe("first");
});

it("puts a refused draft back into a blank composer, states only the error, and Send sends it again", async () => {
  const { composer, field, type, send } = await setup();
  type("first message");
  const first = send();
  composer.fail(first, "offline");
  await composer.updateComplete;
  expect(field.value).toBe("first message");
  const failure = () => composer.querySelector(".composer-failure");
  expect(failure()?.textContent).toContain("Send failed: offline");
  expect(failure()?.textContent).not.toContain("first message");
  expect([...failure()!.querySelectorAll("button")].map((button) => button.textContent?.trim())).toEqual(["Dismiss"]);

  const again = send();
  await composer.updateComplete;

  expect(again).toBe(first);
  expect(field.value).toBe("");
  expect(failure()).toBeNull();
  composer.accept(again);
  await composer.updateComplete;
  expect(failure()).toBeNull();
});

it("sends the restored draft without a file removed from it", async () => {
  const finishReads = manualReads();
  const { composer, type, send } = await setup();
  composer.addFiles([new File(["hello"], "notes.txt", { type: "text/plain" })]);
  finishReads();
  await composer.updateComplete;
  type("see the notes");
  const first = send();
  composer.fail(first, "offline");
  await composer.updateComplete;

  composer.querySelector<HTMLButtonElement>(".chat-attachment-remove")!.click();
  await composer.updateComplete;
  const again = send();
  await composer.updateComplete;

  expect(again.text).toBe("see the notes");
  expect(again.attachments).toEqual([]);
  expect(composer.querySelector(".composer-failure")).toBeNull();
});

it("keeps a failed submission separate from a newer draft and retries that submission once", async () => {
  const { composer, field, type, send } = await setup();
  type("first message");
  const first = send();
  type("new draft");
  composer.fail(first, "offline");
  await composer.updateComplete;
  expect(field.value).toBe("new draft");
  expect(composer.querySelector(".composer-failure")?.textContent).toContain("first message");

  const retried: ComposerSubmission[] = [];
  composer.addEventListener("send", (event) => retried.push((event as CustomEvent<ComposerSubmission>).detail));
  const retry = composer.querySelector<HTMLButtonElement>(".composer-failure .composer-retry")!;
  retry.click();
  retry.click();
  expect(retried).toEqual([first]);
  composer.accept(first);
  await composer.updateComplete;
  expect(composer.querySelector(".composer-failure")).toBeNull();
  expect(field.value).toBe("new draft");
});

it("shows an off-screen failure on return without discarding another conversation's draft", async () => {
  const { composer, field, type, send } = await setup();
  type("for A");
  const submitted = send();
  composer.showThread("B");
  type("for B");
  composer.fail(submitted, "offline");
  await composer.updateComplete;
  expect(composer.querySelector(".composer-failure")).toBeNull();
  composer.showThread("A");
  await composer.updateComplete;
  expect(composer.querySelector(".composer-failure")?.textContent).toContain("for A");
  expect(field.value).toBe("");
  composer.showThread("B");
  expect(field.value).toBe("for B");
});

/// Reads that finish when the test says, as a large file's read does while the user moves on.
function manualReads() {
  const pending: (() => void)[] = [];
  class ManualReader extends EventTarget {
    result: string | null = null;
    readAsDataURL(file: File) {
      pending.push(() => {
        this.result = `data:${file.type};base64,aGVsbG8=`;
        this.dispatchEvent(new Event("load"));
      });
    }
    abort() {
      this.dispatchEvent(new Event("abort"));
    }
  }
  vi.stubGlobal("FileReader", ManualReader);
  return () => pending.splice(0).forEach((finish) => finish());
}

it("releases a dismissed refusal's files once the composer holds a newer draft", async () => {
  const finishReads = manualReads();
  const { composer, type, send } = await setup();
  composer.addFiles([new File(["hello"], "notes.txt", { type: "text/plain" })]);
  finishReads();
  await composer.updateComplete;
  const first = send();
  type("new draft");
  composer.fail(first, "offline");
  await composer.updateComplete;
  const dismiss = [...composer.querySelectorAll<HTMLButtonElement>(".composer-failure .composer-retry")].at(-1)!;
  expect(dismiss.textContent).toBe("Dismiss");

  dismiss.click();

  expect(getAttachmentDataUrl(first.attachments[0]!)).toBeNull();
});

it("keeps a dismissed refusal's files while the composer holds them again", async () => {
  const finishReads = manualReads();
  const { composer, send } = await setup();
  composer.addFiles([new File(["hello"], "notes.txt", { type: "text/plain" })]);
  finishReads();
  await composer.updateComplete;
  const first = send();
  composer.fail(first, "offline");
  await composer.updateComplete;

  [...composer.querySelectorAll<HTMLButtonElement>(".composer-failure .composer-retry")].at(-1)!.click();
  await composer.updateComplete;

  expect(composer.querySelector(".composer-failure")).toBeNull();
  expect([...composer.querySelectorAll(".chat-attachment-file__name")].map((name) => name.textContent)).toEqual(["notes.txt"]);
  expect(getAttachmentDataUrl(send().attachments[0]!)).toBe("data:text/plain;base64,aGVsbG8=");
});

it("finishes reading a file in the conversation it was attached to, and Send waits for it", async () => {
  const finishReads = manualReads();
  const { composer } = await setup();
  const sendButton = () => composer.querySelector<HTMLButtonElement>(".chat-send-btn")!;
  const attachedNames = () =>
    [...composer.querySelectorAll(".chat-attachment-file__name")].map((name) => name.textContent);

  composer.addFiles([new File(["hello"], "notes.txt", { type: "text/plain" })]);
  await composer.updateComplete;
  expect(sendButton().disabled).toBe(true);

  composer.showThread("B");
  finishReads();
  await composer.updateComplete;
  expect(attachedNames()).toEqual([]);

  composer.showThread("A");
  await composer.updateComplete;
  expect(attachedNames()).toEqual(["notes.txt"]);
  expect(sendButton().disabled).toBe(false);
});

describe("the pasted-text editor", () => {
  beforeEach(() => {
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0));
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };
    Element.prototype.getAnimations = () => [];
  });

  afterEach(async () => {
    // The page goes first: its dialogs close through the stubs.
    document.body.replaceChildren();
    await new Promise((resolve) => setTimeout(resolve, 0));
    vi.unstubAllGlobals();
    Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
    Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
    Reflect.deleteProperty(Element.prototype, "getAnimations");
  });

  function paste(field: HTMLTextAreaElement, text: string) {
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", {
      value: { files: [], items: [], getData: (type: string) => (type === "text/plain" ? text : "") },
    });
    field.dispatchEvent(event);
  }

  const editor = () => document.querySelector<HTMLTextAreaElement>('textarea[name="text"]');
  const button = (label: string) =>
    [...document.querySelectorAll<HTMLButtonElement>("button")].find((candidate) => candidate.textContent?.trim() === label)!;
  const edit = (text: string) => {
    editor()!.value = text;
    editor()!.dispatchEvent(new Event("input", { bubbles: true }));
  };

  async function openEditor(composer: JtComposer) {
    composer.querySelector<HTMLButtonElement>(".chat-attachment-file__open")!.click();
    await vi.waitFor(() => expect(editor()).not.toBeNull());
  }

  it("sends the edited paste when the restored draft is edited and sent", async () => {
    const { composer, field, send } = await setup();
    paste(field, "Original paste. ".repeat(100));
    await composer.updateComplete;
    const first = send();
    composer.fail(first, "offline");
    await composer.updateComplete;

    await openEditor(composer);
    edit("A changed draft");
    button("Save").click();
    await vi.waitFor(() => expect(editor()).toBeNull());
    await composer.updateComplete;
    const edited = send();
    await composer.updateComplete;

    expect(getAttachmentDataUrl(edited.attachments[0]!)).toBe("data:text/plain;base64,QSBjaGFuZ2VkIGRyYWZ0");
    expect(composer.querySelector(".composer-failure")).toBeNull();
  });

  it("keeps the text on Cancel, replaces it on Save, and moves it into the field", async () => {
    const { composer, field, type } = await setup();
    type("Draft first line");
    paste(field, "Pasted line. ".repeat(100));
    await composer.updateComplete;
    expect(composer.querySelector(".chat-attachment-file__name")?.textContent).toBe("pasted-text.txt");

    await openEditor(composer);
    edit("Changed and cancelled");
    button("Cancel").click();
    await vi.waitFor(() => expect(editor()).toBeNull());

    await openEditor(composer);
    expect(editor()!.value).toBe("Pasted line. ".repeat(100));
    edit("Edited pasted text: the launch moved to Friday.");
    button("Save").click();
    await vi.waitFor(() => expect(editor()).toBeNull());

    await openEditor(composer);
    expect(editor()!.value).toBe("Edited pasted text: the launch moved to Friday.");
    button("Save and show in text field").click();
    await vi.waitFor(() => expect(editor()).toBeNull());
    await composer.updateComplete;

    expect(field.value).toBe("Draft first line\n\nEdited pasted text: the launch moved to Friday.");
    expect(composer.querySelector(".chat-attachment-file__name")).toBeNull();
    await vi.waitFor(() => expect(document.activeElement).toBe(field));
  });

  it("offers to show the text in the field only up to 5,000 tokens", async () => {
    const { composer, field } = await setup();
    paste(field, "x".repeat(2_000));
    await composer.updateComplete;
    await openEditor(composer);

    edit("x".repeat(20_001));
    expect(button("Save and show in text field").disabled).toBe(true);
    expect(button("Save and show in text field").title).toBe("Too long to show in the text field");
    expect(button("Save").disabled).toBe(false);
    edit("x".repeat(20_000));
    expect(button("Save and show in text field").disabled).toBe(false);
    expect(button("Save and show in text field").title).toBe("");
    edit("   ");
    expect(button("Save").disabled).toBe(true);
    button("Cancel").click();
    await vi.waitFor(() => expect(editor()).toBeNull());
  });
});

it("lets text released at the bar join the draft as a paste does", async () => {
  const { composer, field, type } = await setup();
  type("Hello world");
  field.setSelectionRange(6, 6);

  composer.pasteText("dear ");
  expect(field.value).toBe("Hello dear world");
  expect(field.selectionStart).toBe(11);
  expect(document.activeElement).toBe(field);
  composer.showThread("B");
  composer.showThread("A");
  expect(field.value).toBe("Hello dear world");

  composer.pasteText("x".repeat(1_001));
  await composer.updateComplete;
  expect(field.value).toBe("Hello dear world");
  expect(composer.querySelector(".chat-attachment-file__name")?.textContent).toBe("pasted-text.txt");
});

it("shows the conversation's permission mode and offers the others, Default first", async () => {
  const { composer } = await setup();
  composer.permission = { mode: "workspace", defaultMode: "full", pending: false };
  await composer.updateComplete;
  const trigger = composer.querySelector<HTMLButtonElement>(".chat-controls__permission-trigger")!;
  expect(trigger.getAttribute("aria-label")).toBe("Execution permissions: Workspace");
  trigger.click();
  await composer.updateComplete;
  const menu = composer.querySelector("jt-menu")!;
  await (menu as unknown as { updateComplete: Promise<unknown> }).updateComplete;
  const items = [...menu.querySelectorAll<HTMLButtonElement>("[role=menuitem]")];
  const label = (item: HTMLElement) => {
    const text = item.querySelector(".jt-menu__text")!;
    const description = text.querySelector(".chat-controls__permission-option-description")?.textContent ?? "";
    return text.textContent!.replace(description, "").trim();
  };
  expect(items.map(label)).toEqual([
    "Default (Full Access)", "Read Only", "Guarded", "Workspace", "Full Access",
  ]);
  expect(items.map((item) => item.getAttribute("aria-checked"))).toEqual([null, "false", "false", "true", "false"]);

  let chosen: unknown;
  composer.addEventListener("permission-select", (event) => {
    chosen = (event as CustomEvent).detail;
  }, { once: true });
  items[1].click();
  expect(chosen).toEqual({ threadId: "A", mode: "read-only" });
});

it("waits for the backend before another permission change", async () => {
  const { composer } = await setup();
  composer.permission = { mode: undefined, defaultMode: "full", pending: false };
  await composer.updateComplete;
  const trigger = composer.querySelector<HTMLButtonElement>(".chat-controls__permission-trigger")!;
  // Until the conversation's settings are known, the default is shown and no change is offered.
  expect(trigger.getAttribute("aria-label")).toBe("Execution permissions: Default (Full Access)");
  expect(trigger.disabled).toBe(true);
  composer.permission = { mode: "full", defaultMode: "full", pending: true };
  await composer.updateComplete;
  expect(trigger.disabled).toBe(true);
});
