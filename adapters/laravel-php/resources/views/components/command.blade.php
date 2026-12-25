{{-- One step: what a command does, then the command, with a button that copies it. --}}
@props(['run'])
<li class="step">
    <p>{{ $slot }}</p>
    <div class="command">
        <pre tabindex="0">{{ $run }}</pre>
        {{-- Needs the script, which shows it. --}}
        <button type="button" data-copy hidden><x-astrolab::icon name="copy" /><span>Copy</span></button>
    </div>
</li>
