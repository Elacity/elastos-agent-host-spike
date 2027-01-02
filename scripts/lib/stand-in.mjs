// The server that stands in for Home, or for a website, in a page test.
import http from "node:http";

/** A page that goes away takes back a request that is still on its way. Nobody waits for its answer then. */
export const takenBack = (request, error) => error?.code === "ECONNRESET" && request.aborted && !request.complete;

/** As createServer of node:http, and the test goes on when a request is taken back. Every other error ends it, as before. */
export function createServer(...given) {
  if (typeof given.at(-1) !== "function") return http.createServer(...given);
  const answer = given.pop();
  return http.createServer(...given, async (request, response) => {
    try {
      return await answer(request, response);
    } catch (error) {
      if (!takenBack(request, error)) throw error;
    }
  });
}
