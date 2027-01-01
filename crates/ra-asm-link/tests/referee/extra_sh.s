! What a C compiler does not write for this processor: a distance to a name in another object,
! and addresses with something added.
	.text
	.align	2
	.global	_hop
_hop:
	rts
	nop
	.align	2
	.long	_scale - .
	.long	_scale + 12
	.long	_hop + 4
