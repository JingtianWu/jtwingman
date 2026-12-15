// SSRF policy helpers enforce network target safety for plugin HTTP requests.
import { mergeSsrFPolicies } from "../infra/net/ssrf.js";

export { mergeSsrFPolicies };
// Config-shape doctor migration lives in a leaf module so doctor contract
// closures never load this file's SSRF runtime graph; re-exported here for
// existing callers.
