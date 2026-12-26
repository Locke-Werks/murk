// For tests only. Ergo refuses to send web push to a loopback address, and it wants
// https. Copied into irc/webpush of an unchanged Ergo source tree, this file lets it
// deliver to a relay on 127.0.0.1 over plain http, the way a reverse proxy would hand
// the request on. Everything else about the push is Ergo's own.
package webpush

import "net/http"

type localTransport struct{}

func (localTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	local := req.Clone(req.Context())
	local.URL.Scheme = "http"
	return http.DefaultTransport.RoundTrip(local)
}

func init() {
	httpClient = &http.Client{Transport: localTransport{}}
}
