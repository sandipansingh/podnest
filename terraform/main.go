// Command terraform-provider-podnest manages Podnest from Terraform, OpenTofu and Pulumi.
package main

import (
	"context"
	"flag"
	"log"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/sandipansingh/podnest/terraform/internal/provider"
)

var version = "0.1.0"

func main() {
	debug := flag.Bool("debug", false, "wait for a debugger to attach")
	flag.Parse()
	err := providerserver.Serve(context.Background(), provider.New(version), providerserver.ServeOpts{
		Address: "registry.terraform.io/sandipansingh/podnest",
		Debug:   *debug,
	})
	if err != nil {
		log.Fatal(err)
	}
}
