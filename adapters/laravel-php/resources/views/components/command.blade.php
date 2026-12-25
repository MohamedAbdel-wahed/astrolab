{{-- One step: what a command does, then the command, with a button that copies it. --}}
@props(['run', 'optional' => false])
<li @class(['step', 'optional' => $optional])>
    <p>{{ $slot }}@if ($optional) <em>Optional</em>@endif</p>
    <div class="command">
        <pre tabindex="0">{{ $run }}</pre>
        {{-- Needs the script, which shows it. --}}
        <button type="button" data-copy hidden><x-astrolab::icon name="copy" /><span>Copy</span></button>
    </div>
</li>
