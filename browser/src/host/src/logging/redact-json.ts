import { type RedactionEdit } from "./redact-edit-composition.js";
type RedactionTarget = {
  start: number;
  end: number;
  value: string;
};
export type RedactionCapture = RedactionTarget & {
  redact: (target: RedactionTarget) => RedactionEdit | undefined;
};
