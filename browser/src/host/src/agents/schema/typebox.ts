/**
 * Shared TypeBox schema helpers for agent tools.
 *
 * Tool definitions use these helpers for channel targets and common optional
 * numeric fields so provider-facing schemas stay consistent.
 */
import { Type, type TOptional, type TString } from "typebox";
/** Describe the intended work; completion is reported by the tool result. */
export function executionTitleSchema(options: { required: true }): TString;
export function executionTitleSchema(options?: { required?: false }): TOptional<TString>;
export function executionTitleSchema(options: { required?: boolean } = {}) {
  const schema = Type.String({
    maxLength: 120,
    description: "Every call: short purpose; never claim success. No secrets.",
    ...(options.required ? { minLength: 1, pattern: "\\S" } : {}),
  });
  return options.required ? schema : Type.Optional(schema);
}

type IntegerSchemaOptions = {
  description?: string;
  maximum?: number;
};

type NumberSchemaOptions = {
  description?: string;
  deprecated?: boolean;
  minimum?: number;
  maximum?: number;
  exclusiveMinimum?: number;
  exclusiveMaximum?: number;
};

/** Builds an optional finite number schema with caller-provided metadata. */
export function optionalFiniteNumberSchema(options: NumberSchemaOptions = {}) {
  return Type.Optional(Type.Number(options));
}

/** Builds an optional positive integer schema. */
export function optionalPositiveIntegerSchema(options: IntegerSchemaOptions = {}) {
  return Type.Optional(
    Type.Integer({
      minimum: 1,
      ...options,
    }),
  );
}

/** Builds an optional non-negative integer schema. */
export function optionalNonNegativeIntegerSchema(options: IntegerSchemaOptions = {}) {
  return Type.Optional(
    Type.Integer({
      minimum: 0,
      ...options,
    }),
  );
}
