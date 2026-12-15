import type {
  EncodedImage,
  EncodeOptions,
  ImageTransparency,
  RastermillErrorCode,
} from "rastermill";
import type { ImageProcessorPixelLimits } from "./image-processor-config.js";

export type ImageProcessorOperation =
  | { kind: "encode"; options?: EncodeOptions }
  | { kind: "transparency" };

export type ImageProcessorRequest = {
  input: Uint8Array<ArrayBuffer>;
  limits?: ImageProcessorPixelLimits;
} & ImageProcessorOperation;

export type ImageProcessorReply =
  | { kind: "encode"; value: Omit<EncodedImage, "data"> & { data: Uint8Array<ArrayBuffer> } }
  | { kind: "transparency"; value: ImageTransparency }
  | { kind: "failed"; error: Error; code?: RastermillErrorCode; unavailable: boolean };
