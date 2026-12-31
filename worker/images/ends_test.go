package main

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"
)

// A blob's 200 answer is noted whole when it ends by its length or its last
// chunk, also behind a redirect; one ended by its connection's close, and a
// redirect's own body, are not.
func TestABlobsAnswerIsNotedWholeOnlyWhenItsFramingSaysSo(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/v2/r/blobs/sha256:length":
			w.Header().Set("Content-Length", "5")
			_, _ = w.Write([]byte("hello"))
		case "/v2/r/blobs/sha256:chunked":
			_, _ = w.Write([]byte("hel"))
			w.(http.Flusher).Flush()
			_, _ = w.Write([]byte("lo"))
		case "/v2/r/blobs/sha256:closing":
			hijacked, _, err := w.(http.Hijacker).Hijack()
			if err != nil {
				t.Error(err)
				return
			}
			_, _ = hijacked.Write([]byte("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello"))
			hijacked.Close()
		case "/v2/r/blobs/sha256:moved":
			http.Redirect(w, r, "/store/moved", http.StatusTemporaryRedirect)
		case "/v2/r/blobs/sha256:movedclosing":
			http.Redirect(w, r, "/v2/r/blobs/sha256:closing", http.StatusTemporaryRedirect)
		case "/store/moved":
			w.Header().Set("Content-Length", "5")
			_, _ = w.Write([]byte("hello"))
		}
	}))
	defer server.Close()
	for blob, whole := range map[string]bool{
		"sha256:length":       true,
		"sha256:chunked":      true,
		"sha256:closing":      false,
		"sha256:moved":        true,
		"sha256:movedclosing": false,
	} {
		noted := &ends{}
		request, err := http.NewRequestWithContext(withEnds(context.Background(), noted), http.MethodGet, server.URL+"/v2/r/blobs/"+blob, nil)
		if err != nil {
			t.Fatal(err)
		}
		answer, err := (&http.Client{Transport: notingEnds{http.DefaultTransport}}).Do(request)
		if err != nil {
			t.Fatal(err)
		}
		if body, err := io.ReadAll(answer.Body); err != nil || string(body) != "hello" {
			t.Fatalf("%s: %q, %v", blob, body, err)
		}
		answer.Body.Close()
		if noted.endedWhole(blob) != whole {
			t.Errorf("%s: noted whole %v, want %v", blob, noted.endedWhole(blob), whole)
		}
	}
}
