{{-- Lets the website read one log, and nothing else. Before each command, what it does. --}}
@props(['missing'])
@unless ($missing['tool'])
    <x-astrolab::command run="sudo apt install acl">Installs setfacl, which the next command needs</x-astrolab::command>
@endunless
<x-astrolab::command :run="$missing['run']">Lets the website (<code>{{ $missing['user'] }}</code>) read this log only, until the server replaces it with a new file</x-astrolab::command>
<x-astrolab::command :run="$missing['keep']" optional>Lets it read every new log in this folder, other sites’ too, so you need not repeat the one above</x-astrolab::command>
