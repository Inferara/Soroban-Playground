# Sourced by verify.sh and load-check.sh. gate_relay <pod> [gate] [no-token] sends stdin (a request
# frame from gate-job.py) to the gate (as in SANDBOX_GATE_SOCKET: a socket's path or tcp://host:port;
# by default the one the server uses), after the server's token, and prints the reply. It runs in the
# server container, which is the only one that can reach every gate and has the token.
gate_relay() {
    kubectl -n stellar-ide exec -i "$1" -c server -- perl -MIO::Socket::UNIX -MIO::Socket::INET -e '
        my $address = shift || $ENV{SANDBOX_GATE_SOCKET};
        binmode STDIN; binmode STDOUT; local $/;
        my $request = <STDIN>;
        my $gate = ($address =~ m{^tcp://(.+)} ? IO::Socket::INET->new(PeerAddr => $1, Timeout => 10)
            : IO::Socket::UNIX->new(Peer => $address)) or die "gate: $!";
        local $SIG{PIPE} = "IGNORE";
        my $token = (shift // "") eq "no-token" ? "" : $ENV{SANDBOX_GATE_TOKEN} // "";
        $request = "T" . pack("N", length $token) . $token . $request if length $token;
        print $gate $request; $gate->flush;
        my $chunk; print $chunk while sysread($gate, $chunk, 65536);' "${2-}" "${3-}"
}
