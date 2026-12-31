FROM golang:1.26
RUN apt-get update -qq && apt-get install -y -qq bubblewrap python3 curl git gcc netcat-openbsd procps iproute2 >/dev/null && useradd -m -s /bin/bash me
USER me
