package astrolab

// Stopped reports whether no background goroutine is running.
func (t *Tracker) Stopped() bool {
	if t.done == nil {
		return true
	}
	select {
	case <-t.done:
		return true
	default:
		return false
	}
}
