{{-- Lets the website read one log, and nothing else. --}}
@props(['missing'])
<p>The website runs as the user <code>{{ $missing['user'] }}</code>, who may not read <code>{{ $missing['file'] }}</code>. This allows only reading, and only what it names:</p>
<pre>{{ $missing['run'] }}</pre>
@unless ($missing['tool'])
    <p>If the server says that setfacl is not found, install its package first: it is called acl.</p>
@endunless
<h3>When the log is rotated</h3>
<p>Servers put a new, empty log in place of the old one, often every day, and the new one is closed again. Then this page tells you so, and you can run the line above again.</p>
<p>To allow it once and for all, add this. It is wider: it lets <code>{{ $missing['user'] }}</code> read every log made in that folder from now on, those of other sites too, but nothing outside it:</p>
<pre>{{ $missing['keep'] }}</pre>
