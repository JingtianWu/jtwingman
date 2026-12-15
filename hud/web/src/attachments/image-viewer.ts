// The image viewer: the picture alone over the darkened display, with rounded corners and no
// buttons. Zoom by wheel, double-click and keys, and by pinch where the system delivers it; drag
// pans while zoomed; ← and → move between a message's images; Escape or a click on the backdrop
// closes it. A video shows here in its player, with its own keys.
import Panzoom, { type PanzoomObject } from "@panzoom/panzoom";
import { html, LitElement, nothing, type PropertyValues } from "lit";
import { customElement, property, query, state } from "lit/decorators.js";
import { renderModalDialog } from "../lib/modal-dialog.ts";
import { openAttachmentContextMenu } from "../menus/chat-context-menu.ts";
import { withPromiseModalHost } from "../lib/promise-modal-host.ts";
import { ViewerGalleryController, type ViewerGallery } from "./image-viewer-gallery.ts";
import type { AttachmentTarget, ShownImage } from "./sent-attachments.ts";
import { VideoKeys } from "./video-keys.ts";

const MAX_SCALE = 4;
const DOUBLE_TAP_SCALE = 2.5;

type GestureEvent = UIEvent & { scale: number; clientX: number; clientY: number };

@customElement("jt-image-viewer")
export class JtImageViewer extends LitElement {
  @property() mediaKind: "image" | "video" = "image";
  @property({ attribute: false }) gallery?: ViewerGallery;
  /** What each image is, for its right-click menu. */
  @property({ attribute: false }) shown: readonly ShownImage[] = [];
  @property() src = "";
  @property({ attribute: false }) imageTitle = "";
  @query(".jt-image-viewer__slide") private slide?: HTMLDivElement;
  @query(".jt-image-viewer__stage") private stage?: HTMLDivElement;
  @query(".jt-image-viewer__image") private image?: HTMLImageElement;
  @query(".jt-image-viewer__video") private video?: HTMLVideoElement;
  @state() private scale = 1;

  private panzoom?: PanzoomObject;
  private panzoomImage?: HTMLImageElement;
  private panzoomStage?: HTMLDivElement;
  private backdropPointer: { pointerId: number; clientX: number; clientY: number } | undefined;
  private motionQuery?: MediaQueryList;
  private readonly galleryController = new ViewerGalleryController(() => this.requestUpdate());
  private displayedIndex = 0;
  private readonly videoKeys = new VideoKeys(() => this.video);
  /** Scale when a pinch began, and where the pointer last was: a trackpad pinch has no centre. */
  private gestureScale: number | null = null;
  private pointer = { clientX: 0, clientY: 0 };

  createRenderRoot() {
    return this;
  }

  private get currentImage() {
    return this.hasGallery ? this.galleryController.current : undefined;
  }

  private get hasGallery() {
    return this.mediaKind === "image" && this.galleryController.count > 1;
  }

  override connectedCallback() {
    super.connectedCallback();
    this.motionQuery = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)");
    this.motionQuery?.addEventListener("change", this.handleMotionPreferenceChange);
    document.addEventListener("gesturestart", this.handleGestureStart);
    document.addEventListener("gesturechange", this.handleGestureChange);
    document.addEventListener("gestureend", this.handleGestureEnd);
    if (this.hasUpdated) {
      this.resetGallery();
      this.requestUpdate();
    }
  }

  override disconnectedCallback() {
    this.galleryController.dispose();
    this.motionQuery?.removeEventListener("change", this.handleMotionPreferenceChange);
    this.motionQuery = undefined;
    document.removeEventListener("gesturestart", this.handleGestureStart);
    document.removeEventListener("gesturechange", this.handleGestureChange);
    document.removeEventListener("gestureend", this.handleGestureEnd);
    this.destroyPanzoom();
    super.disconnectedCallback();
  }

  private resetGallery() {
    this.galleryController.reset(this.mediaKind === "image" ? this.gallery : undefined, {
      src: this.src,
      title: this.imageTitle,
    });
  }

  protected override willUpdate(changed: PropertyValues) {
    if (!this.isConnected) {
      return;
    }
    if (changed.has("src") || changed.has("gallery") || changed.has("mediaKind")) {
      this.resetGallery();
    }
  }

  protected override updated(changed: PropertyValues) {
    if (!this.isConnected) {
      return;
    }
    if (
      changed.has("src") ||
      changed.has("gallery") ||
      changed.has("mediaKind") ||
      this.displayedIndex !== this.galleryController.index
    ) {
      this.displayedIndex = this.galleryController.index;
      this.destroyPanzoom();
      this.scale = 1;
      if (this.image?.complete && this.image.naturalWidth > 0) {
        this.initializePanzoom(this.image);
      }
    }
  }

  override render() {
    const video = this.mediaKind === "video";
    const title = (this.currentImage?.title ?? this.imageTitle).trim() || (video ? "Video" : "Image");
    const index = this.galleryController.index;
    const target: AttachmentTarget | undefined = this.shown[index]
      ? { kind: "image", images: this.shown, index, inViewer: true }
      : undefined;
    // The stage takes focus on opening: the viewer's keys act while focus is inside it, and it has
    // no button to take it.
    return html`
      <section
        class="jt-image-viewer"
        aria-label=${title}
        @keydown=${this.handleKeydown}
        @keyup=${this.handleKeyup}
      >
        <div
          class="jt-image-viewer__stage"
          tabindex="-1"
          autofocus
          @pointerdown=${{ handleEvent: this.handleStagePointerDown, capture: true }}
          @pointermove=${this.handleStagePointerMove}
          @pointerup=${this.handleStagePointerUp}
          @pointercancel=${this.handleStagePointerCancel}
          @dblclick=${this.handleDoubleClick}
        >
          ${video
            ? html`<video
                class="jt-image-viewer__video"
                src=${this.src}
                aria-label=${title}
                controls
                autoplay
                playsinline
                tabindex="0"
                @error=${this.handleVideoError}
              ></video>`
            : html`<div class="jt-image-viewer__slide">
                <img
                  class=${this.scale > 1 ? "jt-image-viewer__image zoomed" : "jt-image-viewer__image"}
                  src=${this.currentImage?.src ?? this.src}
                  alt=${title}
                  data-attachment
                  .attachmentTarget=${target}
                  @load=${this.handleImageLoad}
                  @error=${this.handleImageError}
                  @contextmenu=${(event: MouseEvent) => {
                    if (target) {
                      openAttachmentContextMenu(event, event.currentTarget as Element, target, { paneId: "image-viewer" });
                    }
                  }}
                  @dragstart=${(event: DragEvent) => event.preventDefault()}
                />
              </div>`}
        </div>
        ${this.hasGallery && this.galleryController.failed
          ? html`<p class="jt-image-viewer__error" role="alert">Couldn't load the image</p>`
          : nothing}
      </section>
    `;
  }

  private handleImageLoad = (event: Event) => {
    const image = event.currentTarget;
    if (image instanceof HTMLImageElement && image === this.image) {
      this.initializePanzoom(image);
    }
  };

  private handleImageError = (event: Event) => {
    if (event.currentTarget !== this.image) {
      return;
    }
    this.destroyPanzoom();
    this.scale = 1;
  };

  private initializePanzoom(image: HTMLImageElement) {
    const stage = this.stage;
    if (!stage || image !== this.image) {
      return;
    }
    this.destroyPanzoom();
    this.panzoomImage = image;
    this.panzoomStage = stage;
    this.panzoom = Panzoom(image, {
      duration: this.motionQuery?.matches ? 0 : 200,
      maxScale: MAX_SCALE,
      minScale: 1,
      panOnlyWhenZoomed: true,
    });
    image.addEventListener("panzoomchange", this.handlePanzoomChange);
    stage.addEventListener("wheel", this.handleWheel, { passive: false });
  }

  private destroyPanzoom() {
    const image = this.panzoomImage;
    image?.removeEventListener("panzoomchange", this.handlePanzoomChange);
    this.panzoomStage?.removeEventListener("wheel", this.handleWheel);
    this.panzoom?.destroy();
    this.panzoom?.resetStyle();
    image?.style.removeProperty("transform");
    image?.style.removeProperty("transition");
    this.panzoom = undefined;
    this.panzoomImage = undefined;
    this.panzoomStage = undefined;
  }

  private handlePanzoomChange = (event: Event) => {
    if (!(event instanceof CustomEvent)) {
      return;
    }
    const detail: unknown = event.detail;
    if (typeof detail !== "object" || detail === null || !("scale" in detail) || typeof detail.scale !== "number") {
      return;
    }
    this.scale = detail.scale;
    // Back at 1× the picture returns to its place: it cannot be panned there, and zooming out
    // about another point than the one zoomed in on would leave it cut off.
    const moved = ("x" in detail && detail.x !== 0) || ("y" in detail && detail.y !== 0);
    if (detail.scale === 1 && moved) {
      this.panzoom?.reset();
    }
  };

  /**
   * Zooms about a point on screen, as Panzoom's own point zoom does, but measures the image by its
   * layout box. Panzoom's measures what is drawn, which lags its scale by a frame and follows an
   * animated zoom: quick wheel or pinch steps zoomed about the wrong point, and the picture crept
   * up and to the left. It also takes the image to sit at its parent's top-left, while the viewer
   * centres it. The scale is clamped first, so the point stays where it was.
   */
  private zoomAt(toScale: number, point: { clientX: number; clientY: number }) {
    const panzoom = this.panzoom;
    const image = this.panzoomImage;
    const parent = image?.parentElement;
    if (!panzoom || !image || !parent) {
      return;
    }
    const { minScale = 1, maxScale = MAX_SCALE } = panzoom.getOptions();
    const scale = Math.min(Math.max(toScale, minScale), maxScale);
    // The image's centre, its transform origin, where layout put it; transforms move neither box.
    const parentRect = parent.getBoundingClientRect();
    const centreX = parentRect.left + image.offsetLeft - parent.offsetLeft + image.offsetWidth / 2;
    const centreY = parentRect.top + image.offsetTop - parent.offsetTop + image.offsetHeight / 2;
    panzoom.zoom(scale, {
      animate: false,
      focal: { x: (point.clientX - centreX) * scale, y: (point.clientY - centreY) * scale },
    });
  }

  private handleWheel = (event: WheelEvent) => {
    if (!this.panzoom) {
      return;
    }
    event.preventDefault();
    // One wheel step zooms as Panzoom's own wheel zoom does.
    const delta = event.deltaY === 0 && event.deltaX ? event.deltaX : event.deltaY;
    const wheel = delta < 0 ? 1 : -1;
    const step = this.panzoom.getOptions().step ?? 0.3;
    this.zoomAt(this.panzoom.getScale() * Math.exp((wheel * step) / 3), event);
  };

  private handleGestureStart = (event: Event) => {
    if (!this.panzoom) {
      return;
    }
    event.preventDefault();
    this.gestureScale = this.panzoom.getScale();
  };

  private handleGestureChange = (event: Event) => {
    if (!this.panzoom) {
      return;
    }
    event.preventDefault();
    if (this.gestureScale !== null) {
      this.zoomAt(this.gestureScale * (event as GestureEvent).scale, this.pointer);
    }
  };

  private handleGestureEnd = (event: Event) => {
    if (!this.panzoom) {
      return;
    }
    event.preventDefault();
    this.gestureScale = null;
  };

  private handleDoubleClick = (event: MouseEvent) => {
    if (!this.panzoom) {
      return;
    }
    event.preventDefault();
    if (this.scale > 1) {
      this.resetZoom();
      return;
    }
    this.zoomAt(DOUBLE_TAP_SCALE, event);
  };

  private handleStagePointerDown = (event: PointerEvent) => {
    const stage = event.currentTarget;
    if (event.button !== 0 || !event.isPrimary || !(stage instanceof HTMLElement)) {
      this.backdropPointer = undefined;
      return;
    }
    const background = event.target === stage || event.target === this.slide;
    this.backdropPointer = background
      ? { pointerId: event.pointerId, clientX: event.clientX, clientY: event.clientY }
      : undefined;
    if (background) {
      stage.setPointerCapture?.(event.pointerId);
    }
  };

  private handleStagePointerMove = (event: PointerEvent) => {
    this.pointer = { clientX: event.clientX, clientY: event.clientY };
  };

  private handleStagePointerUp = (event: PointerEvent) => {
    const pointer = this.backdropPointer;
    this.backdropPointer = undefined;
    const releaseTarget = document.elementFromPoint(event.clientX, event.clientY);
    const shouldClose =
      event.button === 0 &&
      event.isPrimary &&
      pointer?.pointerId === event.pointerId &&
      (releaseTarget === this.stage || releaseTarget === this.slide) &&
      Math.hypot(event.clientX - pointer.clientX, event.clientY - pointer.clientY) <= 4;
    if (shouldClose) {
      this.emitClose();
    }
  };

  private handleStagePointerCancel = () => {
    this.backdropPointer = undefined;
  };

  private async navigate(delta: number) {
    if (!this.hasGallery || !this.galleryController.canMove(delta)) {
      return;
    }
    await this.galleryController.move(delta);
  }

  private handleMotionPreferenceChange = (event: MediaQueryListEvent) => {
    this.panzoom?.setOptions({ duration: event.matches ? 0 : 200 });
  };

  private zoomIn = () => this.panzoom?.zoomIn();
  private zoomOut = () => this.panzoom?.zoomOut();
  private resetZoom = () => this.panzoom?.reset({ animate: false });

  private handleKeydown = (event: KeyboardEvent) => {
    if (this.mediaKind === "video") {
      this.videoKeys.handle(event);
      return;
    }
    if (this.hasGallery && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
      event.preventDefault();
      event.stopPropagation();
      void this.navigate(event.key === "ArrowRight" ? 1 : -1);
      return;
    }
    if (this.panzoom && (event.key === "+" || event.key === "=")) {
      event.preventDefault();
      this.zoomIn();
      return;
    }
    if (this.panzoom && event.key === "-") {
      event.preventDefault();
      this.zoomOut();
      return;
    }
    if (this.panzoom && event.key === "0") {
      event.preventDefault();
      this.resetZoom();
    }
  };

  private handleKeyup = (event: KeyboardEvent) => {
    if (this.mediaKind === "video") {
      this.videoKeys.handle(event);
    }
  };

  private handleVideoError = () => {
    this.dispatchEvent(new CustomEvent("image-viewer-unavailable", { bubbles: true, composed: true }));
  };

  private emitClose = () => {
    this.dispatchEvent(new CustomEvent("image-viewer-close", { bubbles: true, composed: true }));
  };
}

/** Opens the viewer on one of a message's images; resolves when it closes. */
export function showImageViewer(images: readonly ShownImage[], index: number): Promise<void> {
  const start = images[index];
  if (!start) {
    return Promise.resolve();
  }
  const gallery: ViewerGallery | undefined =
    images.length > 1
      ? {
          index,
          items: images.map((image) => async () => ({ src: image.src, title: image.name })),
        }
      : undefined;
  return withPromiseModalHost<void>({ value: undefined }, (modal) => {
    modal.render(() =>
      renderModalDialog({
        label: start.name,
        description: "Image",
        className: "jt-modal--viewer",
        onCancel: () => modal.finish(),
        content: html`<jt-image-viewer
          .gallery=${gallery}
          .shown=${images}
          src=${start.src}
          .imageTitle=${start.name}
          @image-viewer-close=${() => modal.finish()}
        ></jt-image-viewer>`,
      }),
    );
  });
}

declare global {
  interface HTMLElementTagNameMap {
    "jt-image-viewer": JtImageViewer;
  }
}
