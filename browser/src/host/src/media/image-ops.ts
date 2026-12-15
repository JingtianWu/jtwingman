import {
  isRastermillUnavailableError,
  RastermillUnavailableError,
  readImageProbeFromHeader,
  type ImageProbe,
  type ImageMetadata,
} from "rastermill";
import { createImageProcessor } from "./image-processor.js";

export { MAX_IMAGE_INPUT_PIXELS } from "./image-processor-config.js";

/** Caller-facing image backend availability error, preserving the failed operation and causes. */
class ImageProcessorUnavailableError extends Error {
  readonly code = "IMAGE_PROCESSOR_UNAVAILABLE";
  readonly operation: string;
  readonly causes: unknown[];

  constructor(operation: string, message?: string, causes: unknown[] = []) {
    super(message ?? `Image processor unavailable for ${operation}`, {
      cause: causes.find((cause): cause is Error => cause instanceof Error),
    });
    this.name = "ImageProcessorUnavailableError";
    this.operation = operation;
    this.causes = causes;
  }
}

/** JPEG resize request passed through the media-runtime/plugin SDK surface. */
type ResizeToJpegParams = {
  buffer: Buffer;
  maxSide: number;
  quality: number;
  withoutEnlargement?: boolean;
};

/** Ordered JPEG quality ladder used when shrinking generated or attached images. */
export const IMAGE_REDUCE_QUALITY_STEPS = [85, 75, 65, 55, 45, 35] as const;

/** Detects either the wrapper error or Rastermill's native unavailable error. */
export function isImageProcessorUnavailableError(err: unknown): boolean {
  return err instanceof ImageProcessorUnavailableError || isRastermillUnavailableError(err);
}

/** Builds a descending, de-duplicated max-side search grid for iterative image resizing. */
export function buildImageResizeSideGrid(maxSide: number, sideStart: number): number[] {
  return [sideStart, 1800, 1600, 1400, 1200, 1000, 800]
    .map((value) => Math.min(maxSide, value))
    .filter((value, idx, arr) => value > 0 && arr.indexOf(value) === idx)
    .toSorted((a, b) => b - a);
}

function resolveDisplayImageMetadata(probe: ImageProbe | null): ImageMetadata | null {
  if (!probe) {
    return null;
  }
  // Rastermill reports encoded axes; orientations 5-8 swap the displayed axes.
  if (probe.orientation && probe.orientation >= 5 && probe.orientation <= 8) {
    return { width: probe.height, height: probe.width };
  }
  return { width: probe.width, height: probe.height };
}

/** Reads display dimensions from image header bytes without invoking a full image decode. */
export function readImageMetadataFromHeader(buffer: Buffer): ImageMetadata | null {
  return resolveDisplayImageMetadata(readImageProbeFromHeader(buffer));
}

function wrapRastermillUnavailable(operation: string, error: unknown): never {
  if (error instanceof RastermillUnavailableError) {
    throw new ImageProcessorUnavailableError(operation, error.message, error.causes);
  }
  throw error;
}

/** Fully probes display dimensions through Rastermill when header-only metadata is insufficient. */
export async function getImageMetadata(buffer: Buffer): Promise<ImageMetadata | null> {
  return resolveDisplayImageMetadata(await createImageProcessor().probe(buffer));
}

/** Resizes or encodes image bytes as JPEG through the shared image processor. */
export async function resizeToJpeg(params: ResizeToJpegParams): Promise<Buffer> {
  try {
    return (
      await createImageProcessor().encode(params.buffer, {
        format: "jpeg",
        resize: {
          maxSide: params.maxSide,
          enlarge: params.withoutEnlargement === false,
        },
        quality: params.quality,
      })
    ).data;
  } catch (error) {
    return wrapRastermillUnavailable("resizeToJpeg", error);
  }
}
export type { ImageMetadata };
