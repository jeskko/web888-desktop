// SPDX-License-Identifier: GPL-3.0-or-later
// A small MCP client for the tests: requests to the app's endpoint, and
// its tools' answers.

/** `token` is asked for at each request: it may change. */
export function client(url, token) {
  let n = 0;
  /** One request in a protocol revision: the newest needs no handshake. */
  const rpc = async (method, params = {}, { version = "2026-07-28", key = token(), headers = {} } = {}) => {
    const now = version === "2026-07-28";
    const meta = { "io.modelcontextprotocol/protocolVersion": version, "io.modelcontextprotocol/clientCapabilities": {}, "io.modelcontextprotocol/clientInfo": { name: "test", version: "1" } };
    const r = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json, text/event-stream", Authorization: `Bearer ${key}`, "MCP-Protocol-Version": version, ...(now ? { "Mcp-Method": method, ...(params.name ? { "Mcp-Name": params.name } : {}) } : {}), ...headers },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++n, method, params: now ? { ...params, _meta: meta } : params }),
    });
    const text = await r.text();
    const data = /^data: (\{.*)$/m.exec(text)?.[1] ?? text;
    let body;
    try {
      body = JSON.parse(data);
    } catch {
      body = text;
    }
    return { status: r.status, body };
  };
  const call = async (name, args = {}, how) => {
    const { status, body } = await rpc("tools/call", { name, arguments: args }, how);
    const c = body?.result?.content?.[0];
    if (!c) return { failed: true, value: `${status} ${JSON.stringify(body).slice(0, 200)}` };
    if (c.type === "image") return { failed: false, image: Buffer.from(c.data, "base64"), text: body.result.content[1]?.text };
    let value = c.text;
    try {
      value = JSON.parse(c.text);
    } catch {
      // an error's words
    }
    return { failed: !!body.result.isError, value };
  };
  return { rpc, call };
}
