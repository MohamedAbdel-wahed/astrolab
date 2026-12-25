{{-- Lets the website read one log, and nothing else. Before each command, what it does. --}}
@props(['missing'])
@unless ($missing['tool'])
    <p>Installs setfacl, which the next command needs:</p>
    <pre>sudo apt install acl</pre>
@endunless
<p>Lets the website (<code>{{ $missing['user'] }}</code>) read this log only, until the server replaces it with a new file:</p>
<pre>{{ $missing['run'] }}</pre>
<p>Optional. Lets it read every new log in this folder, other sites’ too, so you need not repeat the one above:</p>
<pre>{{ $missing['keep'] }}</pre>
