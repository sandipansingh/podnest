package main

import (
	"context"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"time"
)

func main() {
	port := os.Getenv("PORT")
	if port == "" {
		port = "8080"
	}

	mux := http.NewServeMux()
	mux.HandleFunc("/", func(w http.ResponseWriter, _ *http.Request) {
		fmt.Fprintln(w, "Hello from Podnest: Go")
	})
	server := &http.Server{Addr: "0.0.0.0:" + port, Handler: mux}

	stop, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()

	go func() {
		log.Printf("Listening on port %s", port)
		if err := server.ListenAndServe(); err != http.ErrServerClosed {
			log.Fatal(err)
		}
	}()

	<-stop.Done()

	// Finish open requests before stopping.
	wait, done := context.WithTimeout(context.Background(), 25*time.Second)
	defer done()
	if err := server.Shutdown(wait); err != nil {
		log.Fatal(err)
	}
}
