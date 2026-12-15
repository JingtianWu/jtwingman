import type { RequestId } from "./protocol/RequestId";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { ServerRequest } from "./protocol/ServerRequest";
import type { PresentationMessage } from "./presentation";
import type { VoiceMessage } from "./voice";
import type { AttachmentAction } from "./attachments/stored-attachments";

type Pending = {
  resolve: (result: unknown) => void;
  reject: (error: Error) => void;
};

declare global {
  interface Window {
    webkit: {
      messageHandlers: {
        hudReady: { postMessage(message: null): void };
        backend: { postMessage(line: string): void };
        presentation: { postMessage(message: PresentationMessage): void };
        externalLink?: { postMessage(message: { type: "open-link"; url: string; target: "external" }): void };
        attachment?: { postMessage(message: { type: AttachmentAction | "check-pdf"; path: string }): Promise<unknown> };
        voice?: { postMessage(message: VoiceMessage): void };
      };
    };
    hud: { receive(line: string): void };
  }
}

export class Client {
  private nextId = 1;
  private pending = new Map<number, Pending>();

  constructor(
    private onNotification: (notification: ServerNotification) => void,
    private onServerRequest: (request: ServerRequest) => void,
    /// The shell did not send an answer to the backend's request: it grants something, and the user
    /// had not just pressed anything.
    private onAnswerRefused: (id: RequestId, message: string) => void = () => {},
  ) {
    window.hud = { receive: (line) => this.receive(line) };
    window.webkit.messageHandlers.hudReady.postMessage(null);
  }

  request<Result>(method: string, params: unknown): Promise<Result> {
    const id = this.nextId++;
    window.webkit.messageHandlers.backend.postMessage(
      JSON.stringify({ id, method, params }),
    );
    return new Promise<Result>((resolve, reject) => {
      this.pending.set(id, {
        resolve: resolve as (result: unknown) => void,
        reject,
      });
    });
  }

  /// Answers a request the backend sent.
  respond(id: RequestId, result: unknown): void {
    window.webkit.messageHandlers.backend.postMessage(JSON.stringify({ id, result }));
  }

  /// Refuses a request the backend sent, so it does not wait for an answer that will not come.
  respondError(id: RequestId, message: string): void {
    window.webkit.messageHandlers.backend.postMessage(
      JSON.stringify({ id, error: { code: -32601, message } }),
    );
  }

  notify(method: string): void {
    window.webkit.messageHandlers.backend.postMessage(
      JSON.stringify({ method }),
    );
  }

  private receive(line: string): void {
    const message = JSON.parse(line);
    if (message.id !== undefined && message.method === undefined) {
      const pending = this.pending.get(message.id);
      this.pending.delete(message.id);
      if (message.error) {
        pending?.reject(new Error(message.error.message));
      } else {
        pending?.resolve(message.result);
      }
    } else if (message.method === "jt/answerRefused") {
      this.onAnswerRefused(message.params.requestId, message.params.message);
    } else if (message.id !== undefined) {
      this.onServerRequest(message as ServerRequest);
    } else {
      this.onNotification(message as ServerNotification);
    }
  }
}
