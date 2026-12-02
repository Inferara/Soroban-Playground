# Sourced by verify.sh and load-check.sh. gate_relay <pod> sends stdin (a request frame from
# gate-job.py) to the gate's socket and prints the reply. It runs in the server container, which
# is the only one besides the gate with that socket.
gate_relay() {
    kubectl -n stellar-ide exec -i "$1" -c server -- perl -MIO::Socket::UNIX -e '
        binmode STDIN; binmode STDOUT; local $/;
        my $request = <STDIN>;
        my $gate = IO::Socket::UNIX->new(Peer => "/var/run/gate/gate.sock") or die "gate: $!";
        print $gate $request; $gate->flush;
        my $chunk; print $chunk while sysread($gate, $chunk, 65536);'
}
