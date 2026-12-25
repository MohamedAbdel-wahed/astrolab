{{-- Lets the website read a log, now and after it is rotated. Before each command, what it does. --}}
@props(['missing'])
@unless ($missing['tool'])
    <x-astrolab::command run="sudo apt install acl">Installs setfacl, which the next command needs</x-astrolab::command>
@endunless
{{-- One command: the first part is for the files that exist, the last for those that rotation makes. --}}
<x-astrolab::command :run="implode(' &&'.PHP_EOL, [...explode(PHP_EOL, $missing['run']), $missing['keep']])">Lets the website (<code>{{ $missing['user'] }}</code>) read this log, and every new log made in its folder, other sites’ too</x-astrolab::command>
