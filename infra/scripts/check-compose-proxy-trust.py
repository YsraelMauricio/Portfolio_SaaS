#!/usr/bin/env python3
"""Validate the private Nginx-to-Axum trust boundary in rendered Compose."""

from __future__ import annotations

import argparse
import ipaddress
import json
import subprocess
import sys


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("-f", "--file", action="append", required=True)
    parser.add_argument("--production", action="store_true")
    args = parser.parse_args()

    command = ["docker", "compose"]
    for compose_file in args.file:
        command.extend(("-f", compose_file))
    command.extend(("config", "--format", "json"))
    config = json.loads(subprocess.check_output(command, text=True))

    services = config["services"]
    backend = services["backend"]
    nginx = services["nginx"]
    networks = config["networks"]
    edge_names = [name for name in networks if name == "api_edge" or name.endswith("_api_edge")]
    if len(edge_names) != 1:
        raise SystemExit(f"Expected one api_edge network, found {edge_names}")
    edge_name = edge_names[0]
    edge = networks[edge_name]

    backend_networks = backend.get("networks", {})
    nginx_networks = nginx.get("networks", {})
    if edge_name not in backend_networks or edge_name not in nginx_networks:
        raise SystemExit("backend and nginx must both join api_edge")
    if "default" not in backend_networks or "default" not in nginx_networks:
        raise SystemExit("backend and nginx must remain connected through the default network")
    if edge.get("internal") is not True:
        raise SystemExit("api_edge must be an internal network")

    backend_aliases = backend_networks[edge_name].get("aliases", [])
    if "backend-api" not in backend_aliases:
        raise SystemExit("backend-api alias must resolve only over api_edge")

    nginx_ip = nginx_networks[edge_name].get("ipv4_address")
    trusted_ip = backend.get("environment", {}).get("TRUSTED_PROXY_IP")
    if not nginx_ip or trusted_ip != nginx_ip:
        raise SystemExit(f"TRUSTED_PROXY_IP {trusted_ip!r} does not match Nginx api_edge IP {nginx_ip!r}")

    pools = edge.get("ipam", {}).get("config", [])
    if not pools:
        raise SystemExit("api_edge must declare an IPAM subnet")
    if not any(ipaddress.ip_address(nginx_ip) in ipaddress.ip_network(pool["subnet"]) for pool in pools):
        raise SystemExit(f"Nginx api_edge IP {nginx_ip} is outside configured subnet(s)")

    if args.production and backend.get("ports"):
        raise SystemExit("staging/production backend must not publish a host port")

    with open("infra/nginx/default.conf", encoding="utf-8") as nginx_file:
        nginx_config = nginx_file.read()
    if "server backend-api:8000;" not in nginx_config:
        raise SystemExit("Nginx API upstream must use the backend-api alias on api_edge")

    print(f"proxy trust ok: backend trusts Nginx {nginx_ip} on {pools[0]['subnet']}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except subprocess.CalledProcessError as error:
        sys.stderr.write(error.stderr or "docker compose config failed\n")
        raise SystemExit(error.returncode)
