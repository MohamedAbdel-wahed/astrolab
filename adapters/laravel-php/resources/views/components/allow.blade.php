{{-- The one command that lets the website read a file. --}}
@props(['missing', 'file'])
<p>The website runs as the user <code>{{ $missing['user'] }}</code>, who may not read <code>{{ $file }}</code>. Allow it on the server:</p>
<pre>{{ $missing['run'] }}</pre>
@if ($missing['restart'])
    <p>Then restart PHP, so that it notices. That group may read other system logs too.</p>
@endif
